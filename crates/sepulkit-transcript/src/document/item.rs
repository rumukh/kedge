//! The parts of a turn, each with the rows that it would have if it stood alone.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use ahp_types::{
    common::Uri,
    state::{ReasoningResponsePart, ResourceResponsePart, ResponsePart},
};
use jiff::Timestamp;
use sepulkit_link::extension::{self, ImageInText, NoteExtra, StretchReason};

use super::{
    Sent, Wish,
    drawing::{self, Drawable, HEAD, count_pieces, first_to_show},
    outcome::{self, Outcome},
    row::{
        Choice, Content, Drawn, Failure, Frame, Gap, Key, Line, Note, Place, Question, Row, Time,
        Tone, Way, What,
    },
};
use crate::{
    call::{self, Call, Detail, Details, Section, Tool},
    contents::Contents,
    drawings::{Drawings, Shown, Subject},
    gallery::{self, Gallery, Image},
    markdown::{self, Markdown},
    recording::Recording,
    rich::Rich,
    safe, sentence, undo, words,
};

/// Thinking without a text is only worth a line if it took as long as this, in milliseconds.
const LONG_THOUGHT: i64 = 5_000;

/// What rows depend on, besides the part itself.
pub struct Context<'a> {
    pub turn: u32,
    pub turn_id: &'a str,
    /// Everything that the user has opened or closed.
    pub open: Opened<'a>,
    pub closed: &'a HashSet<Key>,
    pub contents: &'a mut Contents,
    pub drawings: &'a Drawings,
    /// The part whose failure has ended the turn, if nothing has come after that.
    pub failure: Option<u32>,
    /// No turn has come after this one.
    pub is_last: bool,
    pub device: Option<&'a str>,
    pub is_view_only: bool,
    pub offers_all: bool,
    /// How it goes with what the user has wanted to take back.
    pub undos: &'a HashMap<Key, undo::State>,
    /// Another one as soon as somebody has taken something back. `None` if nobody has.
    pub version: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub enum Opened<'a> {
    These(&'a HashSet<Key>),
    /// Whoever looks for something doesn't care what's closed at the moment.
    Everything,
}

impl Opened<'_> {
    pub fn contains(self, key: &Key) -> bool {
        match self {
            Self::These(keys) => keys.contains(key),
            Self::Everything => true,
        }
    }
}

/// How a part is found again.
#[derive(Clone, Debug, PartialEq)]
enum Id {
    Named(String),
    /// Parts without a name are counted.
    Nth(u8, usize),
}

pub struct Item {
    /// Its number in keys.
    pub part: u32,
    id: Id,
    pub kind: Kind,
    rows: Vec<Row>,
    /// The rows have to be made again from this one on.
    stale: Option<usize>,
    /// Something is different since its turn was laid out.
    pub has_changed: bool,
    /// What the user has decided about it. Whatever the host says about it after that is newer.
    sent: Option<Sent>,
    /// The large contents that its rows are made of.
    used: Vec<Uri>,
    /// What extensions have drawn there, or could draw.
    subjects: Vec<Arc<Subject>>,
    /// It's the last call of its tool in this turn that has something for the user. So that's
    /// visible without a click.
    is_newest: bool,
    group: Group,
    /// What the host has found for this text, each with what it calls it.
    found: Vec<(String, Found)>,
    /// Somebody has taken something back in its turn, and the document hasn't heard of that yet.
    pub has_new_list: bool,
}

/// The group that it's in. That shows all images of its calls. As long as it's closed, it also shows their
/// recordings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    None,
    Open,
    Closed,
}

/// Something that an answer names, as in `![A chart](out/chart.png)`.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Image(Image),
    Recording(Recording),
}

impl Found {
    fn new(part: &ResourceResponsePart) -> Option<(Option<String>, Self)> {
        let about = ImageInText::from_uri(&part.uri);
        let image = Image::shown(part, about.as_ref()).map(Self::Image);
        let found =
            image.or_else(|| Recording::shown(part, about.as_ref()).map(Self::Recording))?;
        Some((about.map(|about| about.address), found))
    }
}

pub enum Kind {
    Text(Markdown),
    Thought(Thought),
    Call(Arc<Call>),
    Found {
        found: Found,
        /// The text before it shows it.
        is_in_text: bool,
    },
    Note(Note, About),
    /// Something that went on in the background has ended.
    Ended {
        /// What it was, and how it has ended.
        title: String,
        /// The rest of the title, from this place on, is code.
        code: Option<usize>,
        /// The end of its output.
        output: String,
    },
    Failure {
        text: Rich,
        needs_sign_in: bool,
        can_resume: bool,
    },
    Outcome {
        outcome: Outcome,
        /// A later turn says the same and more.
        is_outdated: bool,
    },
}

/// What a note is about, if that matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    /// The user has steered the agent. The footer says that.
    Steering,
    /// The agent got to know what extensions can do for it. Users don't need to read that.
    News,
    /// Why the turn has no end: another program was at it, or was closed.
    Unfinished,
    Other,
}

pub struct Thought {
    text: Markdown,
    since: Option<Timestamp>,
    pub took: Option<i64>,
    pub is_over: bool,
}

/// Counts parts without a name.
#[derive(Default)]
struct Counts([usize; 5]);

impl Counts {
    /// Whether this is the name of the part. `count` is what [`Self::next`] says about it.
    fn is(id: &Id, part: &ResponsePart, count: usize) -> bool {
        match (id, name(part)) {
            (Id::Named(id), Ok(name)) => id == name,
            (Id::Nth(kind, number), Err(same)) => *kind == same && *number == count,
            _ => false,
        }
    }

    fn next(&mut self, part: &ResponsePart) -> usize {
        match name(part) {
            Ok(_) => 0,
            Err(kind) => {
                let count = &mut self.0[usize::from(kind)];
                *count += 1;
                *count
            }
        }
    }
}

/// The name of a part, or its kind if it has none.
fn name(part: &ResponsePart) -> Result<&str, u8> {
    match part {
        ResponsePart::Markdown(part) => Ok(&part.id),
        ResponsePart::Reasoning(part) => Ok(&part.id),
        ResponsePart::InputRequest(part) => Ok(&part.request.id),
        ResponsePart::ToolCall(part) => match call::id(&part.tool_call) {
            "" => Err(0),
            id => Ok(id),
        },
        ResponsePart::SystemNotification(_) => Err(1),
        ResponsePart::Error(_) => Err(2),
        ResponsePart::ContentRef(_) => Err(3),
        ResponsePart::Unknown(_) => Err(4),
    }
}

/// What's different in the items of a turn.
pub struct Difference {
    pub has_changed: bool,
    /// The items before this one are still at the same place.
    pub moved: usize,
}

/// Brings the items of a turn up to date. `is_live` says whether the last one can still grow.
pub fn update(
    items: &mut Vec<Item>,
    next_part: &mut u32,
    parts: &[ResponsePart],
    is_live: bool,
) -> Difference {
    let mut counts = Counts::default();
    let mut has_changed = false;
    let mut moved = usize::MAX;
    // The last text, if nothing has come after it but what it names.
    let mut text = None;
    for (index, part) in parts.iter().enumerate() {
        let can_grow = is_live && index + 1 == parts.len();
        let count = counts.next(part);
        let same = items[index..]
            .iter()
            .position(|item| Counts::is(&item.id, part, count));
        match same {
            Some(gone) => {
                // A reply that broke off starts again without some of its parts.
                if gone > 0 {
                    moved = moved.min(index);
                    items.drain(index..index + gone);
                }
                has_changed |= items[index].update(part, can_grow);
            }
            None => {
                moved = moved.min(index);
                *next_part += 1;
                let id = match name(part) {
                    Ok(name) => Id::Named(name.to_owned()),
                    Err(kind) => Id::Nth(kind, count),
                };
                items.insert(index, Item::new(*next_part, id, part, can_grow));
            }
        }
        match part {
            ResponsePart::Markdown(_) => {
                text = Some(index);
                has_changed |= items[index].set_found(found_in_text(&parts[index + 1..]));
            }
            ResponsePart::ContentRef(found) => {
                let address = ImageInText::from_uri(&found.uri).map(|it| it.address);
                let is_shown = |address: String| text.is_some_and(|it| items[it].names(&address));
                let is_shown = address.is_some_and(is_shown);
                has_changed |= items[index].set_in_text(is_shown);
            }
            _ => text = None,
        }
    }
    if items.len() > parts.len() {
        moved = moved.min(parts.len());
        items.truncate(parts.len());
    }
    Difference {
        has_changed: has_changed || moved < usize::MAX,
        moved,
    }
}

/// What belongs to the text before these parts, each with what it calls it.
fn found_in_text(parts: &[ResponsePart]) -> Vec<(String, Found)> {
    let all = parts.iter().map_while(|part| match part {
        ResponsePart::ContentRef(part) => {
            let (address, found) = Found::new(part)?;
            Some((address?, found))
        }
        _ => None,
    });
    all.collect()
}

impl Item {
    fn new(part_number: u32, id: Id, part: &ResponsePart, can_grow: bool) -> Self {
        Self::of(part_number, id, Kind::new(part, can_grow))
    }

    fn of(part_number: u32, id: Id, kind: Kind) -> Self {
        Self {
            part: part_number,
            id,
            kind,
            rows: Vec::new(),
            stale: Some(0),
            has_changed: true,
            sent: None,
            used: Vec::new(),
            subjects: Vec::new(),
            is_newest: false,
            group: Group::None,
            found: Vec::new(),
            has_new_list: false,
        }
    }

    /// Whether AHP calls it that.
    pub fn is_called(&self, name: &str) -> bool {
        matches!(&self.id, Id::Named(id) if id == name)
    }

    /// The same part for another thread, without its rows. It takes no time, because it shares what's
    /// long in there.
    pub fn copy(&self) -> Self {
        Self::of(self.part, self.id.clone(), self.kind.copy())
    }

    /// The rows in which an extension has drawn some text, as they are now.
    pub fn drawn(&self) -> impl Iterator<Item = &Row> {
        let rows = self.rows.iter().filter(|_| !self.subjects.is_empty());
        rows.filter(|row| matches!(&*row.content, Content::View(view) if !view.texts().is_empty()))
    }

    /// Its rows have to be made again, because something else that they depend on has changed.
    pub fn forget(&mut self) {
        (self.stale, self.has_changed) = (Some(0), true);
    }

    /// Nobody can see it at the moment, so it needs no rows.
    pub fn hide(&mut self) {
        (self.rows, self.used, self.subjects) = Default::default();
        (self.stale, self.has_changed) = (Some(0), false);
    }

    /// See `is_newest`.
    pub fn set_newest(&mut self, is_newest: bool) {
        if self.is_newest != is_newest {
            self.is_newest = is_newest;
            self.forget();
        }
    }

    pub fn set_group(&mut self, group: Group) {
        if self.group != group {
            self.group = group;
            if !self.images().is_empty() || !self.recordings().is_empty() {
                self.forget();
            }
        }
    }

    /// See `found`. Returns whether something is different.
    fn set_found(&mut self, found: Vec<(String, Found)>) -> bool {
        let is_new = self.found != found;
        if is_new {
            self.found = found;
            self.forget();
        }
        is_new
    }

    /// See [`Kind::Found`]. Returns whether something is different.
    fn set_in_text(&mut self, is_shown: bool) -> bool {
        let Kind::Found { is_in_text, .. } = &mut self.kind else {
            return false;
        };
        let is_new = *is_in_text != is_shown;
        if is_new {
            *is_in_text = is_shown;
            self.forget();
        }
        is_new
    }

    /// Whether it's a text that calls an image like this.
    fn names(&self, address: &str) -> bool {
        let Kind::Text(text) = &self.kind else {
            return false;
        };
        let mut images = text.blocks().iter().flat_map(|block| &block.images);
        images.any(|image| image.address == address)
    }

    /// The images that it has returned, if it's a call.
    pub fn images(&self) -> &[Image] {
        match &self.kind {
            Kind::Call(call) => call.images.as_ref().map_or(&[], |gallery| &gallery.images),
            _ => &[],
        }
    }

    /// The same for recordings.
    pub fn recordings(&self) -> &[Recording] {
        match &self.kind {
            Kind::Call(call) => &call.recordings,
            _ => &[],
        }
    }

    pub fn subjects(&self) -> &[Arc<Subject>] {
        &self.subjects
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Text(_))
    }

    /// Whether an extension could draw something here: what the user sees of a tool, or code in one
    /// of these languages.
    pub fn has_drawings(&self, has_views: bool, languages: &[String]) -> bool {
        match &self.kind {
            Kind::Call(call) => has_views && call.view.is_some(),
            Kind::Text(text) if !languages.is_empty() => text.blocks().iter().any(|block| {
                let markdown::Kind::Code(code) = &block.kind else {
                    return false;
                };
                code.is_first && languages.contains(&code.fence.language())
            }),
            _ => false,
        }
    }

    /// The rows of the block of code that starts with this block, as the model has written it.
    pub fn written(&self, turn: u32, block: usize) -> Option<Vec<Row>> {
        let Kind::Text(text) = &self.kind else {
            return None;
        };
        let blocks = block..block + count_pieces(text.blocks().get(block..)?);
        Some(
            blocks
                .map(|block| self.block_row(turn, text, block, false))
                .collect(),
        )
    }

    /// The names of the large contents that its rows are made of.
    pub fn used(&self) -> &[Uri] {
        &self.used
    }

    pub fn uses(&self, content: &str) -> bool {
        self.used.iter().any(|used| used == content)
    }

    /// The user has decided something about it, see [`Sent::replace`].
    pub fn sent(&mut self, wish: Wish, problem: Option<String>) -> bool {
        let is_news = Sent::replace(&mut self.sent, wish, problem);
        if is_news {
            self.forget();
        }
        is_news
    }

    /// Returns whether something is different.
    pub fn update(&mut self, part: &ResponsePart, can_grow: bool) -> bool {
        let first = match (&mut self.kind, part) {
            (Kind::Text(text), ResponsePart::Markdown(part)) => {
                text.update(&part.content, !can_grow)
            }
            (Kind::Thought(thought), ResponsePart::Reasoning(part)) => {
                thought.update(part, can_grow)
            }
            (Kind::Call(call), ResponsePart::ToolCall(part)) => {
                let is_same = call.is(&part.tool_call);
                if !is_same {
                    *call = Arc::new(Call::new(&part.tool_call));
                }
                (!is_same).then_some(0)
            }
            // Usually, nothing of the others changes. But a reply can also come again with
            // something else under the same name.
            (kind, _) => {
                let new = Kind::new(part, can_grow);
                (!kind.says_the_same(&new)).then(|| {
                    match (kind, new) {
                        (Kind::Outcome { outcome, .. }, Kind::Outcome { outcome: new, .. }) => {
                            self.has_new_list |= outcome.replace(new.summary);
                        }
                        (kind, new) => *kind = new,
                    }
                    0
                })
            }
        };
        self.stale = [self.stale, first].into_iter().flatten().min();
        if first.is_some() {
            (self.has_changed, self.sent) = (true, None);
        }
        first.is_some()
    }

    /// The one line that stands for it, if it has one.
    pub fn is_step(&self) -> bool {
        match &self.kind {
            // What the user should see isn't hidden in a group.
            Kind::Call(call) => {
                let gallery = call.images.as_ref();
                let has_made_images = gallery.is_some_and(|it| it.kind == gallery::Kind::Large);
                !call.asks() && !self.is_newest && !has_made_images
            }
            Kind::Thought(_) => true,
            _ => false,
        }
    }

    /// Whether it's a call with this ID that waits for the user.
    pub fn asks_about(&self, call: &str) -> bool {
        matches!(&self.kind, Kind::Call(it) if it.asks() && it.id() == call)
    }

    pub fn is_failure(&self) -> bool {
        matches!(self.kind, Kind::Failure { .. })
    }

    pub fn outcome(&self) -> Option<&Outcome> {
        match &self.kind {
            Kind::Outcome { outcome, .. } => Some(outcome),
            _ => None,
        }
    }

    /// See [`Kind::Outcome`]. Returns whether something is different.
    pub fn set_outdated(&mut self, is_now: bool) -> bool {
        let Kind::Outcome { is_outdated, .. } = &mut self.kind else {
            return false;
        };
        let is_new = *is_outdated != is_now;
        if is_new {
            *is_outdated = is_now;
            self.forget();
        }
        is_new
    }

    /// Whether the user can decide something about it, now or as soon as they may.
    pub fn needs_decision(&self) -> bool {
        self.is_failure() || matches!(&self.kind, Kind::Call(call) if call.asks())
    }

    /// Whether there's nothing of it to see.
    pub fn is_invisible(&self) -> bool {
        match &self.kind {
            Kind::Text(text) => text.blocks().is_empty(),
            Kind::Thought(thought) => thought.is_invisible(),
            Kind::Note(_, about) => matches!(about, About::Steering | About::News),
            Kind::Found { is_in_text, .. } => *is_in_text,
            Kind::Outcome { is_outdated, .. } => *is_outdated,
            Kind::Call(_) | Kind::Ended { .. } | Kind::Failure { .. } => false,
        }
    }

    pub(super) fn key(&self, turn: u32, place: Place) -> Key {
        Key {
            turn,
            part: self.part,
            place,
        }
    }

    /// The rows of this part, and how many of them at the start are the same as the last time.
    /// The gap above the first one isn't right yet.
    pub fn rows(&mut self, context: &mut Context) -> (&[Row], usize) {
        self.has_changed = false;
        let Some(first) = self.stale.take() else {
            return (&self.rows, self.rows.len());
        };
        // In a long text, everything but its end stays as it is.
        let first = match &self.kind {
            Kind::Text(text) => first_to_show(text, first),
            _ => 0,
        };
        let is_kept = |row: &Row| {
            row.key
                .block()
                .is_some_and(|block| (block as usize) < first)
        };
        let kept = self.rows.partition_point(is_kept);
        let old = self.rows.split_off(kept);
        let mut new = match &self.kind {
            Kind::Text(text) => self.text_rows(context, text, first, false),
            _ => self.make_rows(context),
        };
        self.used = context.contents.take_used();
        keep_same(&old, &mut new);
        self.rows.extend(new);
        let subjects = self.rows.iter().filter_map(|row| row.subject.clone());
        self.subjects = subjects.collect();
        self.subjects.dedup_by(|one, other| Arc::ptr_eq(one, other));
        (&self.rows, kept)
    }

    fn make_rows(&self, context: &mut Context) -> Vec<Row> {
        let frame = match &self.kind {
            Kind::Call(call) if call.asks() => Frame::Question,
            _ => Frame::None,
        };
        let turn = context.turn;
        let row = |place, gap, level, content| Row {
            key: self.key(turn, place),
            gap,
            level,
            frame,
            subject: None,
            is_wanted: false,
            content: Arc::new(content),
        };
        let line = self.key(turn, Place::Line);
        let is_open = context.open.contains(&line);
        match &self.kind {
            Kind::Text(text) => self.text_rows(context, text, 0, false),
            Kind::Thought(thought) => {
                let line = Content::Line(thought.line(is_open));
                let mut rows = vec![row(Place::Line, Gap::Small, 0, line)];
                if is_open {
                    rows.extend(self.text_rows(context, &thought.text, 0, true));
                    if let Some(first) = rows.get_mut(1) {
                        first.gap = Gap::Small;
                    }
                }
                rows
            }
            Kind::Call(call) if call.asks() => {
                let is_open = |section| {
                    let key = self.key(context.turn, Place::Detail(section, 0));
                    context.open.contains(&key)
                };
                let (details, known) = call.question(context.contents, is_open);
                let id = call.id().to_owned();
                let approve = Sent::progress(&self.sent, Wish::Approve);
                let deny = Sent::progress(&self.sent, Wish::Deny);
                let device = context.device.map(str::to_owned);
                let head = Content::Question(Question {
                    title: call.wish(),
                    device: device.clone(),
                    reason: Rich::sentence(&call.reason()),
                });
                let mut rows = vec![row(Place::Question, Gap::Medium, 0, head)];
                rows.extend(detail_rows(details, 0, row));
                let choice = Content::Choice(Choice {
                    turn: context.turn_id.to_owned(),
                    call: id,
                    device,
                    is_view_only: context.is_view_only,
                    offers_all: context.offers_all,
                    known,
                    answer: (approve.0 || deny.0).then_some(approve.0),
                    problem: approve.1.or(deny.1),
                });
                rows.push(row(Place::Choice, Gap::Medium, 0, choice));
                rows
            }
            Kind::Call(call) => {
                let view = call.view.as_ref().filter(|_| {
                    let is_shown = is_open || self.is_newest && !context.closed.contains(&line);
                    is_shown && !context.drawings.is_off
                });
                // If there's nothing to see, nobody needs a frame that says so.
                let view = view.map(|view| (view, context.drawings.look(&view.subject, None)));
                let view = view.filter(|(_, (shown, _))| !matches!(shown, Shown::Nothing));
                let content = Content::Line(Line {
                    what: What::Call(call.status),
                    tool: call.tool,
                    title: Rich::title(&call.title),
                    code: call.code,
                    keeps_end: false,
                    note: call.note.clone(),
                    keeps_words: false,
                    time: call.time(),
                    is_open: Some(is_open || view.is_some()),
                });
                let mut rows = vec![row(Place::Line, Gap::Small, 0, content)];
                if is_open {
                    let is_open = |section| {
                        let key = self.key(context.turn, Place::Detail(section, 0));
                        context.open.contains(&key)
                    };
                    let details = call.body(context.contents, is_open);
                    rows.extend(detail_rows(details, 1, row));
                }
                if let Some(gallery) = &call.images
                    && (is_open || self.group == Group::None)
                {
                    let images = Content::Images(Gallery {
                        // Whoever has opened it wants to see them.
                        kind: match is_open {
                            true => gallery::Kind::Large,
                            false => gallery.kind,
                        },
                        images: gallery.images.clone(),
                    });
                    rows.push(row(Place::Images, Gap::Small, 1, images));
                }
                if !call.recordings.is_empty() && (is_open || self.group != Group::Closed) {
                    let recordings = Content::Recordings {
                        recordings: call.recordings.clone(),
                        hidden: 0,
                    };
                    rows.push(row(Place::Recordings, Gap::Small, 1, recordings));
                }
                if let Some((view, (shown, is_wanted))) = view {
                    let head = Drawn {
                        extension: view.extension.clone(),
                        shows_code: None,
                    };
                    let mut drawn = drawing::rows(line, head, &shown);
                    drawing::mark(&mut drawn, &view.subject, is_wanted);
                    rows.append(&mut drawn);
                }
                rows
            }
            Kind::Found {
                is_in_text: true, ..
            } => Vec::new(),
            Kind::Found { found, .. } => {
                let content = match found {
                    Found::Image(image) => Content::Images(Gallery {
                        kind: gallery::Kind::Large,
                        images: vec![image.clone()],
                    }),
                    Found::Recording(recording) => Content::Recordings {
                        recordings: vec![recording.clone()],
                        hidden: 0,
                    },
                };
                vec![row(Place::Images, Gap::Medium, 0, content)]
            }
            Kind::Note(note, _) => {
                vec![row(
                    Place::Line,
                    Gap::Medium,
                    0,
                    Content::Note(note.clone()),
                )]
            }
            Kind::Ended {
                title,
                code,
                output,
            } => {
                let content = Content::Line(Line {
                    what: What::Call(call::Status::Done),
                    tool: Tool::Command,
                    title: Rich::title(title),
                    code: *code,
                    keeps_end: false,
                    note: String::new(),
                    keeps_words: false,
                    time: None,
                    is_open: Some(is_open),
                });
                let mut rows = vec![row(Place::Line, Gap::Small, 0, content)];
                if is_open {
                    let is_open = |section| {
                        let key = self.key(context.turn, Place::Detail(section, 0));
                        context.open.contains(&key)
                    };
                    let details = call::output(output, is_open);
                    rows.extend(detail_rows(details, 1, row));
                }
                rows
            }
            Kind::Failure {
                text,
                needs_sign_in,
                can_resume,
            } => {
                let way = if context.failure != Some(self.part) {
                    Way::Over
                } else if context.is_view_only {
                    Way::Elsewhere
                } else if *needs_sign_in {
                    Way::SignIn
                } else if *can_resume {
                    Way::Resume
                } else {
                    Way::Prompt
                };
                let (is_resuming, problem) = match way {
                    // The host knows it by now.
                    Way::Over => (false, None),
                    _ => Sent::progress(&self.sent, Wish::Resume),
                };
                let failure = Content::Failure(Failure {
                    turn: context.turn_id.to_owned(),
                    text: text.clone(),
                    way,
                    is_resuming,
                    problem,
                });
                vec![row(Place::Line, Gap::Medium, 0, failure)]
            }
            Kind::Outcome {
                is_outdated: true, ..
            } => Vec::new(),
            Kind::Outcome { outcome, .. } => {
                let (open, undos) = (context.open, context.undos);
                let made = outcome.rows(&mut outcome::Surroundings {
                    turn: context.turn_id,
                    contents: context.contents,
                    version: context.version,
                    is_open: &|place| open.contains(&self.key(turn, place)),
                    undo: &|place| undos.get(&self.key(turn, place)).cloned(),
                    is_view_only: context.is_view_only,
                    is_last: context.is_last,
                });
                made.into_iter()
                    .map(|(place, gap, level, content)| row(place, gap, level, content))
                    .collect()
            }
        }
    }

    /// The rows of a text, from this block on.
    fn text_rows(
        &self,
        context: &mut Context,
        text: &Markdown,
        first: usize,
        is_thought: bool,
    ) -> Vec<Row> {
        let turn = context.turn;
        let mut rows = Vec::with_capacity(text.blocks().len().saturating_sub(first));
        let mut index = first;
        while index < text.blocks().len() {
            let code = Drawable::find(text, index, context.drawings);
            let Some(code) = code.filter(|_| !is_thought) else {
                rows.push(self.block_row(turn, text, index, is_thought));
                index += 1;
                continue;
            };
            let start = rows.len();
            let (shown, is_wanted) = context.drawings.look(&code.subject, Some(code.painter));
            let head = self.key(turn, Place::Drawn(index as u32, HEAD));
            let shows_code = context.open.contains(&head);
            let has_drawing = matches!(shown, Shown::Sheet(_));
            if has_drawing {
                let drawn = Drawn {
                    extension: code.painter.extension.clone(),
                    shows_code: Some(shows_code),
                };
                let shown = if shows_code { Shown::Nothing } else { shown };
                rows.append(&mut drawing::rows(head, drawn, &shown));
                let block = &text.blocks()[index];
                rows[start].gap = block_gap(block);
                for row in &mut rows[start..] {
                    row.level = block.nest.len() as u8;
                }
            }
            if !has_drawing || shows_code {
                let pieces = index..index + code.count;
                rows.extend(pieces.map(|piece| self.block_row(turn, text, piece, false)));
            }
            // Comparing it with itself takes no time, and it can be long.
            let known = self.subjects.iter().find(|known| ***known == code.subject);
            let subject = known.cloned().unwrap_or_else(|| code.subject.into());
            // Whoever may only watch can't let an extension do something.
            let is_wanted = is_wanted && !context.is_view_only;
            drawing::mark(&mut rows[start..], &subject, is_wanted);
            index += code.count;
        }
        rows
    }

    fn block_row(&self, turn: u32, text: &Markdown, index: usize, is_thought: bool) -> Row {
        let block = &text.blocks()[index];
        let has_some = |block: &markdown::Block| self.found_for(block).next().is_some();
        let before = index.checked_sub(1).map(|index| &text.blocks()[index]);
        let is_near_image = has_some(block) || before.is_some_and(|before| has_some(before));
        let (mut images, mut recordings) = (Vec::new(), Vec::new());
        for found in self.found_for(block) {
            match found {
                Found::Image(image) => images.push(image),
                Found::Recording(recording) => recordings.push(recording),
            }
        }
        let content = Content::Block {
            block: block.clone(),
            is_thought,
            images,
            recordings,
        };
        Row {
            key: self.key(turn, Place::Block(index as u32)),
            gap: match block_gap(block) {
                // The text around an image doesn't touch it.
                Gap::None if is_near_image && block.text().is_some() => Gap::Small,
                gap => gap,
            },
            level: is_thought.into(),
            frame: Frame::None,
            subject: None,
            is_wanted: false,
            content: Arc::new(content),
        }
    }

    /// What the host has found for this block.
    fn found_for(&self, block: &markdown::Block) -> impl Iterator<Item = Found> {
        let named = block.images.iter().filter(|_| !self.found.is_empty());
        named.filter_map(|named| {
            let mut all = self.found.iter();
            let (_, found) = all.find(|(address, _)| *address == named.address)?;
            Some(match found.clone() {
                Found::Image(image) => Found::Image(image.named(&named.text)),
                Found::Recording(recording) => Found::Recording(recording.called(&named.text)),
            })
        })
    }
}

impl Kind {
    fn new(part: &ResponsePart, can_grow: bool) -> Self {
        let note = |text: &str, tone| Note {
            text: Rich::sentence(&sentence::with_clear_quotes(&safe::message(text))),
            tone,
        };
        let other = |text: &str| Self::Note(note(text, Tone::Quiet), About::Other);
        match part {
            ResponsePart::Markdown(part) => Self::Text(Markdown::new(&part.content, !can_grow)),
            ResponsePart::Reasoning(part) => {
                let mut thought = Thought {
                    text: Markdown::default(),
                    since: None,
                    took: None,
                    is_over: false,
                };
                thought.update(part, can_grow);
                Self::Thought(thought)
            }
            ResponsePart::ToolCall(part) => Self::Call(Arc::new(Call::new(&part.tool_call))),
            ResponsePart::SystemNotification(part) => {
                let extra = extension::from_meta(part.meta.as_ref()).unwrap_or(NoteExtra::Other);
                if let NoteExtra::Changes(summary) = extra {
                    return Self::Outcome {
                        outcome: Outcome::new(summary),
                        is_outdated: false,
                    };
                }
                let tone = match extra {
                    // The model lacks something that the user may count on.
                    NoteExtra::FreshStretch {
                        why: StretchReason::Repair,
                        ..
                    }
                    | NoteExtra::Refused => Tone::Warning,
                    // It's normal that older parts of a long conversation are cleared or summarised.
                    _ => Tone::Quiet,
                };
                if extra == NoteExtra::Background
                    && let Some(ended) = Self::ended(part.content.as_text())
                {
                    return ended;
                }
                let about = match extra {
                    NoteExtra::Steered => About::Steering,
                    NoteExtra::Unfinished => About::Unfinished,
                    NoteExtra::News => About::News,
                    _ => About::Other,
                };
                Self::Note(note(part.content.as_text(), tone), about)
            }
            ResponsePart::Error(part) => Self::Failure {
                text: Rich::literal(&safe::message(&part.error.message)),
                needs_sign_in: part.error.error_type == "signInNeeded",
                can_resume: part.resumable == Some(true),
            },
            ResponsePart::ContentRef(part) if let Some((_, found)) = Found::new(part) => {
                Self::Found {
                    found,
                    is_in_text: false,
                }
            }
            ResponsePart::ContentRef(part) => {
                let kind = part.content_type.as_deref().unwrap_or("unknown type");
                let size = part.size_hint.and_then(|size| u64::try_from(size).ok());
                let size = size.map_or(String::new(), |size| format!(", {}", words::size(size)));
                other(&format!(
                    "A content that Sepulkit can't show yet ({kind}{size})"
                ))
            }
            ResponsePart::InputRequest(part) => {
                let message = part.request.message.as_deref().unwrap_or("Something");
                let state = match &part.response {
                    Some(_) => "It has been answered.",
                    None => "Sepulkit can't answer such questions yet.",
                };
                Self::Note(
                    note(
                        &format!("The agent asks: {message}\n{state}"),
                        Tone::Warning,
                    ),
                    About::Other,
                )
            }
            ResponsePart::Unknown(_) => {
                other("Something that this version of Sepulkit doesn't know")
            }
        }
    }
}

impl Kind {
    /// `None` if there's nothing but one line. Then a note has more room for it.
    fn ended(text: &str) -> Option<Self> {
        let (first, output) = text.trim_end().split_once('\n')?;
        let (title, code) = match first.strip_suffix('`').and_then(|it| it.split_once('`')) {
            Some((before, command)) => {
                let before = safe::title(before);
                let title = format!("{before} {}", safe::title(command));
                (title, Some(before.len() + 1))
            }
            None => (safe::title(first), None),
        };
        Some(Self::Ended {
            title,
            code,
            output: output.to_owned(),
        })
    }

    /// See [`Item::copy`].
    fn copy(&self) -> Self {
        match self {
            Self::Text(text) => Self::Text(text.as_it_is()),
            Self::Thought(thought) => Self::Thought(Thought {
                text: thought.text.as_it_is(),
                ..*thought
            }),
            Self::Call(call) => Self::Call(call.clone()),
            Self::Found { found, is_in_text } => Self::Found {
                found: found.clone(),
                is_in_text: *is_in_text,
            },
            Self::Note(note, about) => Self::Note(note.clone(), *about),
            Self::Ended {
                title,
                code,
                output,
            } => Self::Ended {
                title: title.clone(),
                code: *code,
                output: output.clone(),
            },
            Self::Failure {
                text,
                needs_sign_in,
                can_resume,
            } => Self::Failure {
                text: text.clone(),
                needs_sign_in: *needs_sign_in,
                can_resume: *can_resume,
            },
            Self::Outcome {
                outcome,
                is_outdated,
            } => Self::Outcome {
                outcome: outcome.clone(),
                is_outdated: *is_outdated,
            },
        }
    }

    /// For those that don't change on their own.
    fn says_the_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Note(note, about), Self::Note(other, same)) => note == other && about == same,
            (
                Self::Ended { title, output, .. },
                Self::Ended {
                    title: other,
                    output: same,
                    ..
                },
            ) => title == other && output == same,
            (
                Self::Failure {
                    text,
                    needs_sign_in,
                    can_resume,
                },
                Self::Failure {
                    text: other,
                    needs_sign_in: needs,
                    can_resume: can,
                },
            ) => text == other && needs_sign_in == needs && can_resume == can,
            // The text before it says where it is.
            (Self::Found { found, .. }, Self::Found { found: other, .. }) => found == other,
            // The turns after it say whether it's outdated.
            (Self::Outcome { outcome, .. }, Self::Outcome { outcome: other, .. }) => {
                outcome.summary == other.summary
            }
            _ => false,
        }
    }
}

impl Thought {
    /// Returns the first row that may be different.
    fn update(&mut self, part: &ReasoningResponsePart, can_grow: bool) -> Option<usize> {
        let is_over = !can_grow || part.duration.is_some();
        let has_changed = is_over != self.is_over || part.duration != self.took;
        self.is_over = is_over;
        self.took = part.duration;
        self.since = part.started_at.as_ref().and_then(|at| at.parse().ok());
        let text = self.text.update(&part.content, is_over);
        (has_changed || text.is_some()).then_some(0)
    }

    /// Some models don't say what they think.
    fn is_invisible(&self) -> bool {
        let is_short = self.took.is_none_or(|took| took < LONG_THOUGHT);
        self.text.blocks().is_empty() && self.is_over && is_short
    }

    fn line(&self, is_open: bool) -> Line {
        let title = match (self.is_over, self.took) {
            (false, _) => "Thinking".to_owned(),
            (true, Some(took)) if took >= 1_000 => format!("Thought for {}", words::duration(took)),
            (true, _) => "Thought".to_owned(),
        };
        Line {
            what: What::Thought {
                is_over: self.is_over,
            },
            tool: Tool::Other,
            title: Rich::title(&title),
            code: None,
            keeps_end: false,
            note: String::new(),
            keeps_words: false,
            time: self.since.filter(|_| !self.is_over).map(Time::Since),
            is_open: (!self.text.blocks().is_empty()).then_some(is_open),
        }
    }
}

impl Call {
    fn time(&self) -> Option<Time> {
        match self.status {
            call::Status::Running(since) => since.map(Time::Since),
            _ => self.took.map(Time::Took),
        }
    }
}

pub(crate) fn block_gap(block: &markdown::Block) -> Gap {
    match &block.kind {
        _ if block.continues => Gap::None,
        markdown::Kind::Code(code) if !code.is_first => Gap::None,
        markdown::Kind::Table(table) if !table.is_first => Gap::None,
        markdown::Kind::Heading(..) => Gap::Large,
        markdown::Kind::Text(_) if block.is_tight => Gap::Small,
        _ => Gap::Medium,
    }
}

fn detail_rows(
    details: Details,
    level: u8,
    row: impl Fn(Place, Gap, u8, Content) -> Row,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(details.len());
    let (mut was_want, mut was_means) = (false, false);
    for (section, number, content) in details {
        let place = Place::Detail(section, number);
        let Content::Detail(detail) = &content else {
            rows.push(row(place, Gap::Tiny, level, content));
            continue;
        };
        let gap = match detail {
            _ if detail.goes_on() == Some(true) => Gap::None,
            // It's about what's above it.
            Detail::Quote(_) if was_want => Gap::Tiny,
            // What it could do is the point. The rest only says why.
            Detail::Quote(_) | Detail::Caption(_) if was_means => Gap::Medium,
            _ => Gap::Small,
        };
        was_means = matches!(detail, Detail::Means(_));
        was_want = match detail {
            Detail::Want(..) | Detail::Change(_) | Detail::Toggle { .. } => true,
            Detail::Quote(_) => was_want,
            _ => false,
        };
        // It belongs to the line of its file.
        let is_below = matches!(section, Section::File(_));
        rows.push(row(place, gap, level + u8::from(is_below), content));
    }
    rows
}

/// Uses the old content for each row that still says the same.
pub fn keep_same(old: &[Row], new: &mut [Row]) {
    // Most rows are still at the same place.
    let mut others = HashMap::new();
    for (index, row) in new.iter_mut().enumerate() {
        let same = match old.get(index).filter(|old| old.key == row.key) {
            Some(same) => Some(same),
            None => {
                if others.is_empty() {
                    others.extend(old.iter().map(|row| (row.key, row)));
                }
                others.get(&row.key).copied()
            }
        };
        if let Some(same) = same.filter(|same| is_equal(&same.content, &row.content)) {
            row.content = same.content.clone();
        }
    }
}

fn is_equal(old: &Content, new: &Content) -> bool {
    match (old, new) {
        // Blocks that haven't changed are the same objects already, so this saves a comparison.
        (
            Content::Block {
                block: old,
                images: before,
                recordings: heard,
                ..
            },
            Content::Block {
                block: new,
                images,
                recordings,
                ..
            },
        ) => Arc::ptr_eq(old, new) && before == images && heard == recordings,
        (old, new) => old == new,
    }
}
