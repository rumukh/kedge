//! The rows of a conversation, the way in which Kotlin gets them.
//!
//! What they say is decided in [`sepulkit_transcript`], for the desktop app as well. Here, each of them
//! only gets a form that can cross the border. Kotlin counts text in UTF-16, so all places in texts
//! do, too.

use std::ops::Range;

use jiff::Timestamp;
use sepulkit_desktop::key::HostId;
use sepulkit_highlight::Kind;
use sepulkit_link::changes;
use sepulkit_text::find::Words;
use sepulkit_transcript::{
    call::{self, Detail},
    diff::{self, Change},
    document::{self, Frame, Older, Tone, Way, What},
    gallery,
    link::Target,
    markdown::{self, Alignment, Block, Marker, Nest},
    recording::{self, Recording},
    rich::{Rich, Style},
    undo::{Offer, State},
};
use serde::{Deserialize, Serialize};

use crate::{
    message::Scope,
    parts::{self, Hands, Node},
    pictures::Image,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// It stays the same for as long as the row exists, whatever happens to its text.
    pub id: u32,
    /// The space above it, from 0 to 5: none, tiny, small, medium, large, and before a new turn.
    pub gap: u8,
    /// How far it's indented, because it belongs to something above it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub level: u8,
    /// It's a part of what the user is asked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_asked: bool,
    /// An extension has drawn it, together with rows around it, and whether it's the last one of
    /// these. Nobody should take that for something that Sepulkit says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawn: Option<bool>,
    pub content: Content,
}

fn is_zero(number: &u8) -> bool {
    *number == 0
}

pub(crate) fn is_false(value: &bool) -> bool {
    !value
}

/// Text with its looks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Text {
    pub text: String,
    /// Three numbers for each part that isn't ordinary text: where it starts, where it ends, and
    /// what it looks like, see [`looks`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub styles: Vec<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub start: u32,
    pub end: u32,
    /// For the browser. Without it, it leads to a file on the other device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The address only works on the other device itself.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_only_there: bool,
    /// Where it leads, for the user.
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Content {
    /// Stands for the turns before the first one that's loaded.
    Older {
        problem: Option<String>,
    },
    /// What the user has written, or a piece of it.
    Prompt {
        text: Text,
        author: Option<String>,
        at: Option<i64>,
        is_first: bool,
        is_last: bool,
        is_code: bool,
        /// They're below the text, and large.
        images: Vec<Image>,
        /// The names of everything else that came with it.
        attachments: Vec<String>,
        /// What a tap on its last line does, if it's long.
        fold: Option<String>,
    },
    /// Text of a reply or of the model's thoughts.
    Text {
        text: Text,
        /// From 1 to 6 for a heading, and 0 for everything else.
        heading: u8,
        is_thought: bool,
        nest: Nested,
        /// Those that it names. They're below it, and large. If the text is empty, it only stood for
        /// them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<Image>,
    },
    /// A block of code, or a piece of a long one.
    Code {
        text: Text,
        /// What it says about its language.
        info: String,
        is_first: bool,
        is_last: bool,
        nest: Nested,
    },
    Table {
        columns: Vec<Column>,
        rows: Vec<Vec<Text>>,
        /// The first row is its head.
        has_head: bool,
        nest: Nested,
        /// Those that it names, below it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<Image>,
    },
    Rule {
        nest: Nested,
    },
    /// Something that the agent did, in one line.
    Line {
        what: Doing,
        title: Text,
        /// The rest of the title, from this place on, is code.
        code: Option<u32>,
        /// If there's no room for all of it, it loses its beginning. The name of a file is at the end of its path.
        #[serde(default, skip_serializing_if = "is_false")]
        keeps_end: bool,
        /// Why it isn't just done, or what else there's to say.
        note: String,
        /// Nobody may miss what it says, so all of its words have to be there, except for code.
        #[serde(default, skip_serializing_if = "is_false")]
        keeps_words: bool,
        /// In milliseconds.
        took: Option<i64>,
        since: Option<i64>,
        /// `None` if there's nothing more to see.
        is_open: Option<bool>,
    },
    Caption {
        text: Text,
    },
    /// What calls have returned that can be seen.
    Images {
        images: Vec<Image>,
        /// The agent has only looked at them. So they're small, and one line is enough. The newest
        /// ones are at its end.
        is_strip: bool,
    },
    /// A part of an open call that's code: a command, values, an output, or a file.
    Box {
        text: Text,
        is_command: bool,
        is_first: bool,
        is_last: bool,
    },
    Diff {
        text: Text,
        lines: Vec<DiffLine>,
        is_first: bool,
        is_last: bool,
        /// Somebody has taken it back.
        #[serde(default, skip_serializing_if = "is_false")]
        is_undone: bool,
    },
    /// Takes back something that the agent has changed, or puts it back again, see [`Order::Undo`].
    ///
    /// [`Order::Undo`]: crate::message::Order::Undo
    Undo {
        /// It's the upper edge of a change, in the same box. Otherwise, it's about the whole file.
        edge: Option<Edge>,
        /// What's taken back, or what the host has said about that.
        done: Option<Text>,
        /// What the button says, and what it's called for people who can't see what's around it. `None` if there isn't
        /// one.
        button: Option<String>,
        name: Option<String>,
        is_under_way: bool,
        /// Why nothing has happened. If it `asks`, the user can want it all the same.
        problem: Option<Text>,
        asks: bool,
    },
    /// Stands for lines that aren't shown.
    Fold {
        text: String,
    },
    /// Shows or hides the rows after it.
    Toggle {
        text: String,
        is_open: bool,
    },
    /// A text with a sign that says what it is.
    Remark {
        text: Text,
        sign: Sign,
    },
    /// The start of something that an extension has drawn.
    Extension {
        name: String,
        /// If it's a block of code: whether the user sees the code instead.
        shows_code: Option<bool>,
    },
    /// Something in there, or in a panel.
    View {
        root: Node,
    },
    /// The start of what the user is asked.
    Question {
        title: String,
        device: Option<String>,
        reason: Text,
    },
    /// The end of it, with the buttons.
    Choice {
        device: Option<String>,
        is_view_only: bool,
        /// Besides yes and no, there's a yes to everything from now on, and this is for what it counts.
        offers_all: Option<Scope>,
        known: Known,
        /// The answer that's on its way to the host.
        answer: Option<bool>,
        problem: Option<String>,
    },
    Failure {
        turn: String,
        text: Text,
        way: Forward,
        is_resuming: bool,
        problem: Option<String>,
    },
    /// What a turn took, below everything else in it.
    Footer {
        end: End,
        parts: Vec<String>,
    },
    /// The last row of a turn that isn't over.
    Working {
        activity: Option<String>,
        since: Option<i64>,
        asks: bool,
        is_view_only: bool,
        is_stopping: bool,
        problem: Option<String>,
    },
}

/// Where a change begins, in the box with all changes of a file.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    /// The box begins here, too.
    pub is_first: bool,
    /// The file has more lines before this one.
    pub has_gap: bool,
}

/// The lists and quotes that something is in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Nested {
    /// From the outside to the inside: `q` for a quote, `l` for a list.
    pub inside: String,
    /// How many of them contain the row before it, too.
    pub shared: usize,
    /// If it starts an item of a list, such as `•` or `2.`. `[x]` and `[ ]` are for tasks.
    pub markers: Vec<String>,
}

/// The widths of its longest word and of its longest line are multiples of the font's size.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    /// 0 for left, 1 for the middle, 2 for right.
    pub side: u8,
    pub least: f32,
    pub most: f32,
}

/// What a line is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Doing {
    Thought {
        is_over: bool,
    },
    /// Several calls together.
    Group {
        is_live: bool,
        has_problem: bool,
    },
    Call {
        tool: Tool,
        status: Status,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    Command,
    Edit,
    Read,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// The model still writes it, or it's running.
    Active,
    /// It waits for the user.
    Asks,
    Done,
    Failed,
    /// Nobody knows what it has done, or it couldn't run.
    Unclear,
    /// It was cancelled, denied or skipped.
    Over,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// ` `, `+` or `-`, and `.` for a gap between two places in the file.
    pub sign: char,
    /// It has started in the row before.
    #[serde(default, skip_serializing_if = "is_false")]
    pub goes_on: bool,
    /// Its number in the new file, or in the old one if it's gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    pub start: u32,
    pub end: u32,
    /// What's different from the line that it replaces or that replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Sign {
    /// It's only for information.
    Info,
    Warning,
    /// Something that an extension wants to do.
    Want,
    /// Something that's different from its version before.
    Change,
    /// The words of somebody else. Nobody should take them for something that Sepulkit says.
    Quote,
}

/// Whether everything is there that a question is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Known {
    All,
    Coming,
    Failed,
    /// The host doesn't say it.
    Hidden,
}

/// How it can go on after a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Forward {
    /// It has gone on already.
    Over,
    /// Only with another prompt.
    Prompt,
    /// Only with full control, and the user may only watch.
    Elsewhere,
    Resume,
    /// Somebody has to sign in on that device first.
    SignIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum End {
    Done,
    Stopped,
    Failed,
    Steered,
    Unfinished,
}

/// What a style looks like, in one number. The lowest eight bits are the looks, and what's above
/// them is what it is in a programming language: 0 for nothing, and then as in [`KINDS`].
pub mod looks {
    pub const BOLD: u32 = 1;
    pub const ITALIC: u32 = 2;
    pub const STRUCK: u32 = 4;
    pub const CODE: u32 = 8;
    pub const LINK: u32 = 16;
    /// Sepulkit says it, and not whoever has written the rest.
    pub const ADDED: u32 = 32;
    /// The other way round.
    pub const QUOTED: u32 = 64;
    pub const QUIET: u32 = 128;
    /// What the user has looked for. No language has so many kinds.
    pub const FOUND: u32 = 0xff00;
}

/// In the order of their numbers, which start at 1.
pub const KINDS: [Kind; 19] = [
    Kind::Comment,
    Kind::Keyword,
    Kind::String,
    Kind::Escape,
    Kind::Number,
    Kind::Constant,
    Kind::Function,
    Kind::Type,
    Kind::Property,
    Kind::Attribute,
    Kind::Tag,
    Kind::Variable,
    Kind::Heading,
    Kind::Emphasis,
    Kind::Strong,
    Kind::Link,
    Kind::Code,
    Kind::Inserted,
    Kind::Deleted,
];

fn look(style: &Style) -> u32 {
    let looks = [
        (style.bold, looks::BOLD),
        (style.italic, looks::ITALIC),
        (style.struck, looks::STRUCK),
        (style.code, looks::CODE),
        (style.link, looks::LINK),
        (style.added, looks::ADDED),
        (style.quoted, looks::QUOTED),
        (style.quiet, looks::QUIET),
    ];
    let looks = looks.iter().filter(|(is_on, _)| *is_on);
    let looks: u32 = looks.map(|(_, bit)| bit).sum();
    let kind = style
        .kind
        .and_then(|kind| KINDS.iter().position(|it| *it == kind));
    looks | kind.map_or(0, |kind| (kind as u32 + 1) << 8)
}

/// Counts in UTF-16 where a place in a text is. It's fast if the places come in order.
struct Counter<'a> {
    text: &'a str,
    byte: usize,
    units: u32,
}

impl<'a> Counter<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            byte: 0,
            units: 0,
        }
    }

    fn at(&mut self, byte: usize) -> u32 {
        if byte < self.byte {
            *self = Self::new(self.text);
        }
        let part = self.text.get(self.byte..byte).unwrap_or_default();
        self.units += part.encode_utf16().count() as u32;
        self.byte = byte;
        self.units
    }

    fn range(&mut self, range: &Range<usize>) -> (u32, u32) {
        (self.at(range.start), self.at(range.end))
    }
}

impl From<&Rich> for Text {
    fn from(rich: &Rich) -> Self {
        let text = rich.text();
        let mut counter = Counter::new(text);
        let mut styles = Vec::with_capacity(rich.styles().len() * 3);
        for (range, style) in rich.styles() {
            let (start, end) = counter.range(range);
            styles.extend([start, end, look(style)]);
        }
        let mut counter = Counter::new(text);
        let links = rich.links().iter().map(|link| {
            let (start, end) = counter.range(&link.shown);
            Link {
                start,
                end,
                address: match &link.target {
                    Target::Address(address) => Some(address.clone()),
                    Target::File { .. } => None,
                },
                is_only_there: matches!(&link.target, Target::Address(_) if link.target.is_only_there()),
                label: link.label(),
            }
        });
        Self {
            links: links.collect(),
            styles,
            text: text.to_owned(),
        }
    }
}

impl Text {
    /// A text in which the user has found something, at these places.
    pub fn with_hits(text: String, hits: &[Range<usize>]) -> Self {
        let mut shown = Self {
            text,
            ..Self::default()
        };
        shown.mark(hits);
        shown
    }

    fn mark(&mut self, places: &[Range<usize>]) {
        let mut counter = Counter::new(&self.text);
        for place in places {
            let (start, end) = counter.range(place);
            self.styles.extend([start, end, looks::FOUND]);
        }
    }
}

/// Marks what the user has looked for, wherever people can read it in this row.
pub fn mark(content: &mut Content, words: &Words) {
    let texts: Vec<&mut Text> = match content {
        Content::Prompt { text, .. }
        | Content::Text { text, .. }
        | Content::Code { text, .. }
        | Content::Line { title: text, .. }
        | Content::Caption { text }
        | Content::Box { text, .. }
        | Content::Remark { text, .. } => vec![text],
        Content::Table { rows, .. } => rows.iter_mut().flatten().collect(),
        _ => Vec::new(),
    };
    for text in texts {
        let (places, _) = words.places(&text.text);
        text.mark(&places);
    }
}

/// Leaves out the last lines of a prompt that only stand for its images. Those are right below.
fn without_labels(rich: &Rich) -> Text {
    let text = rich.text();
    let length = |text: &str| text.split_whitespace().map(str::len).sum::<usize>();
    let is_only_labels = |line: Range<usize>| {
        let quiet = rich.styles().iter().filter(|(_, style)| style.quiet);
        let quiet = quiet.filter(|(it, _)| line.start <= it.start && it.end <= line.end);
        let labels = quiet.map(|(range, _)| &text[range.clone()]);
        let labels = labels.filter(|it| it.starts_with('[') && it.ends_with(']'));
        let labels: usize = labels.map(length).sum();
        labels > 0 && labels == length(&text[line])
    };
    let mut end = text.len();
    while end > 0 {
        let start = text[..end].rfind('\n').map_or(0, |at| at + 1);
        if !is_only_labels(start..end) {
            break;
        }
        end = text[..start].trim_end().len();
    }
    let mut shown = Text::from(rich);
    let last = Counter::new(text).at(end);
    shown.text.truncate(end);
    shown.links.retain(|link| link.end <= last);
    let (styles, _) = shown.styles.as_chunks::<3>();
    let styles = styles.iter().filter(|[_, end, _]| *end <= last);
    shown.styles = styles.flatten().copied().collect();
    shown
}

/// A row for Kotlin. `id` is what the two halves call it, and `host` is the device that it's from.
pub fn row(row: &document::Row, id: u32, host: &HostId) -> Row {
    Row {
        id,
        gap: parts::gap(row.gap),
        level: row.level,
        is_asked: row.frame == Frame::Question,
        drawn: match row.frame {
            Frame::Extension { is_last } => Some(is_last),
            Frame::None | Frame::Question => None,
        },
        content: content(&row.content, host),
    }
}

fn millis(at: Timestamp) -> i64 {
    at.as_millisecond()
}

fn content(content: &document::Content, host: &HostId) -> Content {
    use document::Content as From;
    let show = |images: &[gallery::Image]| -> Vec<Image> {
        let images = images.iter();
        images.map(|image| Image::new(image, host)).collect()
    };
    match content {
        From::Older(older) => Content::Older {
            problem: match older {
                Older::Waiting | Older::Loading => None,
                Older::Failed(problem) => Some(problem.clone()),
            },
        },
        From::Prompt(prompt) => Content::Prompt {
            text: match prompt.images.is_empty() || prompt.code.is_some() {
                true => (&prompt.text).into(),
                false => without_labels(&prompt.text),
            },
            author: prompt.author.clone(),
            at: prompt.at.map(millis),
            is_first: prompt.is_first,
            is_last: prompt.is_last,
            is_code: prompt.code.is_some(),
            images: show(&prompt.images),
            attachments: {
                // The text already has those that are only files.
                let all = prompt.recordings.iter();
                let came = all.filter(|it| matches!(it.source, recording::Source::Kept(_)));
                let others = prompt.attachments.iter();
                others.chain(came.map(|it| &it.name)).cloned().collect()
            },
            fold: prompt.fold.clone(),
        },
        From::Block {
            block,
            is_thought,
            images,
            recordings,
        } => {
            let mut row = from_block(block, *is_thought, show(images));
            // Nothing else stands for a recording here.
            if content.is_only_images()
                && recordings.is_empty()
                && let Content::Text { text, .. } = &mut row
            {
                *text = Text::default();
            }
            row
        }
        From::Line(line) => from_line(line),
        From::Detail(detail) => from_detail(detail),
        From::Images(gallery) => Content::Images {
            images: show(&gallery.images),
            is_strip: gallery.kind == gallery::Kind::Strip,
        },
        From::Recordings { recordings, hidden } => {
            let all = recordings.iter().map(Recording::describe);
            let more = (*hidden > 0).then(|| format!("{hidden} more"));
            let all: Vec<String> = more.into_iter().chain(all).collect();
            Content::Caption {
                text: (&Rich::literal(&all.join("\n"))).into(),
            }
        }
        From::Drawn(drawn) => Content::Extension {
            name: drawn.extension.clone(),
            shows_code: drawn.shows_code,
        },
        From::View(view) => Content::View {
            root: parts::node(view, &Hands::default()),
        },
        From::Question(question) => Content::Question {
            title: question.title.clone(),
            device: question.device.clone(),
            reason: (&question.reason).into(),
        },
        From::Choice(choice) => Content::Choice {
            device: choice.device.clone(),
            is_view_only: choice.is_view_only,
            // Whoever knows for what it counts has to say that.
            offers_all: choice.offers_all.then(Scope::default),
            known: match choice.known {
                call::Known::All => Known::All,
                call::Known::Coming => Known::Coming,
                call::Known::Failed => Known::Failed,
                call::Known::Hidden => Known::Hidden,
            },
            answer: choice.answer,
            problem: choice.problem.clone(),
        },
        From::Note(note) => Content::Remark {
            text: (&note.text).into(),
            sign: match note.tone {
                Tone::Quiet => Sign::Info,
                Tone::Warning => Sign::Warning,
            },
        },
        From::Failure(failure) => Content::Failure {
            turn: failure.turn.clone(),
            text: (&failure.text).into(),
            way: match failure.way {
                Way::Over => Forward::Over,
                Way::Prompt => Forward::Prompt,
                Way::Elsewhere => Forward::Elsewhere,
                Way::Resume => Forward::Resume,
                Way::SignIn => Forward::SignIn,
            },
            is_resuming: failure.is_resuming,
            problem: failure.problem.clone(),
        },
        From::Footer(footer) => Content::Footer {
            end: match footer.end {
                document::End::Done => End::Done,
                document::End::Stopped => End::Stopped,
                document::End::Failed => End::Failed,
                document::End::Steered => End::Steered,
                document::End::Unfinished => End::Unfinished,
            },
            parts: footer.parts.clone(),
        },
        From::Working(working) => Content::Working {
            activity: working.activity.clone(),
            since: working.since.map(millis),
            asks: working.asks,
            is_view_only: working.is_view_only,
            is_stopping: working.is_stopping,
            problem: working.problem.clone(),
        },
    }
}

pub(crate) fn column(column: &markdown::Column) -> Column {
    Column {
        side: match column.alignment {
            Alignment::Left => 0,
            Alignment::Center => 1,
            Alignment::Right => 2,
        },
        least: column.least,
        most: column.most,
    }
}

pub(crate) fn from_block(block: &Block, is_thought: bool, images: Vec<Image>) -> Content {
    let nest = nested(block);
    let text = |text: &Rich, heading: u8, nest: Nested, images| Content::Text {
        text: text.into(),
        heading,
        is_thought,
        nest,
        images,
    };
    match &block.kind {
        markdown::Kind::Text(it) => text(it, 0, nest, images),
        markdown::Kind::Heading(level, it) => text(it, *level, nest, images),
        markdown::Kind::Code(code) => Content::Code {
            text: (&code.text).into(),
            info: code.fence.info.clone(),
            is_first: code.is_first,
            is_last: code.is_last,
            nest,
        },
        markdown::Kind::Table(table) => Content::Table {
            columns: table.columns.iter().map(column).collect(),
            rows: table
                .rows
                .iter()
                .map(|row| row.iter().map(Text::from).collect())
                .collect(),
            has_head: table.is_first,
            nest,
            images,
        },
        markdown::Kind::Rule => Content::Rule { nest },
    }
}

fn nested(block: &Block) -> Nested {
    let inside = block.nest.iter().map(|nest| match nest {
        Nest::Quote => 'q',
        Nest::List => 'l',
    });
    let markers = block.markers.iter().map(|marker| match marker {
        Marker::Bullet => "•".to_owned(),
        Marker::Number(number, end) => format!("{number}{end}"),
        Marker::Task { is_done: true } => "[x]".to_owned(),
        Marker::Task { is_done: false } => "[ ]".to_owned(),
    });
    Nested {
        inside: inside.collect(),
        shared: block.shared,
        markers: markers.collect(),
    }
}

fn from_line(line: &document::Line) -> Content {
    let title = Text::from(&line.title);
    let code = line.code.map(|at| Counter::new(line.title.text()).at(at));
    let (took, since) = match line.time {
        None => (None, None),
        Some(document::Time::Took(took)) => (Some(took), None),
        Some(document::Time::Since(since)) => (None, Some(millis(since))),
    };
    Content::Line {
        what: match line.what {
            What::Thought { is_over } => Doing::Thought { is_over },
            What::Group {
                is_live,
                has_problem,
            } => Doing::Group {
                is_live,
                has_problem,
            },
            What::Call(status) => Doing::Call {
                tool: from_tool(line.tool),
                status: from_status(status),
            },
            What::Outcome { tone, is_known } => Doing::Call {
                tool: from_tool(line.tool),
                status: match tone {
                    _ if !is_known => Status::Active,
                    changes::Tone::Failed => Status::Failed,
                    changes::Tone::Warning => Status::Unclear,
                    changes::Tone::Quiet => Status::Done,
                },
            },
        },
        title,
        code,
        keeps_end: line.keeps_end,
        note: line.note.clone(),
        keeps_words: line.keeps_words,
        took,
        since,
        is_open: line.is_open,
    }
}

fn from_tool(tool: call::Tool) -> Tool {
    match tool {
        call::Tool::Command => Tool::Command,
        call::Tool::Edit => Tool::Edit,
        call::Tool::Read => Tool::Read,
        call::Tool::Other => Tool::Other,
    }
}

fn from_status(status: call::Status) -> Status {
    use call::Status as From;
    match status {
        From::Writing | From::Running(_) => Status::Active,
        From::Asks => Status::Asks,
        From::Done => Status::Done,
        From::Failed => Status::Failed,
        From::Lost | From::NeedsSignIn | From::NotRun => Status::Unclear,
        From::Cancelled | From::Denied | From::Skipped | From::Unfinished | From::Unknown => {
            Status::Over
        }
    }
}

fn from_detail(detail: &Detail) -> Content {
    let remark = |text: &Rich, sign: Sign| Content::Remark {
        text: text.into(),
        sign,
    };
    match detail {
        Detail::Caption(text) | Detail::Note(text) => Content::Caption { text: text.into() },
        Detail::Code {
            text,
            role,
            is_first,
            is_last,
            ..
        } => Content::Box {
            text: text.into(),
            is_command: *role == call::Role::Command,
            is_first: *is_first,
            is_last: *is_last,
        },
        Detail::Diff {
            piece,
            is_first,
            is_last,
            is_undone,
            ..
        } => Content::Diff {
            lines: diff_lines(piece),
            text: (&piece.text).into(),
            is_first: *is_first,
            is_last: *is_last,
            is_undone: *is_undone,
        },
        Detail::Undo(offer) => from_offer(offer),
        Detail::Fold(text) => Content::Fold {
            text: text.text().to_owned(),
        },
        Detail::Toggle { text, is_open } => Content::Toggle {
            text: text.clone(),
            is_open: *is_open,
        },
        Detail::Problem(text) | Detail::Means(text) => remark(text, Sign::Warning),
        Detail::Want(_, text) => remark(text, Sign::Want),
        Detail::Change(text) => remark(text, Sign::Change),
        Detail::Quote(text) => remark(text, Sign::Quote),
    }
}

fn from_offer(offer: &Offer) -> Content {
    let done = || {
        offer
            .done
            .as_deref()
            .map(|done| Text::from(&Rich::title(done)))
    };
    let (done, problem) = match &offer.state {
        State::Done(text) => (Some(text.into()), None),
        State::Asks(text) | State::Stopped(text) => (done(), Some(text.into())),
        State::Ready | State::UnderWay => (done(), None),
    };
    Content::Undo {
        edge: offer.edge.map(|edge| Edge {
            is_first: edge.is_first,
            has_gap: edge.has_gap,
        }),
        done,
        button: offer.button.clone(),
        name: offer.name(),
        is_under_way: offer.state == State::UnderWay,
        problem,
        asks: matches!(offer.state, State::Asks(_)),
    }
}

pub(crate) fn diff_lines(piece: &diff::Piece) -> Vec<DiffLine> {
    let mut counter = Counter::new(piece.text.text());
    let lines = piece.lines.iter().enumerate().map(|(index, line)| {
        let (start, end) = counter.range(&line.range);
        let changed = Some(&line.changed).filter(|changed| !changed.is_empty());
        let changed = changed.map(|changed| counter.range(changed));
        DiffLine {
            sign: match line.change {
                Change::Same => ' ',
                Change::Added => '+',
                Change::Removed => '-',
                Change::Gap => '.',
            },
            goes_on: index == 0 && piece.continues,
            number: line.new.or(line.old),
            start,
            end,
            changed,
        }
    });
    lines.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kotlin counts an emoji as two and an umlaut as one, and Rust as four and as two.
    #[test]
    fn places_are_counted_like_in_kotlin() {
        let text = "ä🎉 b https://example.com/ä";
        let rich = Rich::literal(text);
        let shown = Text::from(&rich);
        let units: Vec<u16> = shown.text.encode_utf16().collect();
        let part = |start: u32, end: u32| {
            String::from_utf16(&units[start as usize..end as usize]).unwrap()
        };
        let [link] = &shown.links[..] else {
            panic!("{shown:?}");
        };
        assert_eq!(part(link.start, link.end), "https://example.com/ä");
        assert_eq!(shown.styles.len() % 3, 0);
        assert_eq!(shown.styles[2] & looks::LINK, looks::LINK);
        assert_eq!(shown.styles[..2], [link.start, link.end]);

        let mut counter = Counter::new(text);
        assert_eq!((counter.at(6), counter.at(2)), (3, 1), "also backwards");
    }

    #[test]
    fn what_the_user_looks_for_is_marked() {
        let text = |text: &str| Text {
            text: text.into(),
            ..Text::default()
        };
        let mut table = Content::Table {
            columns: Vec::new(),
            rows: vec![
                vec![text("🎉 pearl"), text("clam")],
                vec![text("Pearls, pearls")],
            ],
            has_head: false,
            nest: Nested::default(),
            images: Vec::new(),
        };
        mark(&mut table, &Words::new("PEARL").unwrap());
        let Content::Table { rows, .. } = table else {
            unreachable!()
        };
        let marks = rows.iter().flatten().map(|text| &*text.styles);
        let (first, second) = ([3, 8, looks::FOUND], [0, 5, looks::FOUND]);
        let last = [second, [8, 13, looks::FOUND]].concat();
        assert_eq!(marks.collect::<Vec<_>>(), [&first[..], &[], &last]);
    }

    #[test]
    fn lines_that_only_stand_for_images_are_left_out() {
        let shown = |text: &str| {
            let mut rich = Rich::literal(text);
            for (start, label) in text.match_indices("[Image") {
                let end = start + text[start..].find(']').unwrap() + 1;
                assert!(!label.is_empty());
                rich.make_quiet(start..end);
            }
            without_labels(&rich)
        };
        let text = |text| shown(text).text;
        assert_eq!(text("Lööks\n[Image 1] [Image 2]"), "Lööks");
        assert_eq!(text("Look\n\n[Image 1]\n[Image 2: a.png]"), "Look");
        assert_eq!(text("[Image]"), "");
        assert_eq!(text("Look at [Image]"), "Look at [Image]");
        assert_eq!(text("[Image 1]\nand [Image 2]"), "[Image 1]\nand [Image 2]");
        assert_eq!(
            text("A list:\n[x]"),
            "A list:\n[x]",
            "the user has written that"
        );
        let text = shown("ä [Image 1]\n[Image 2]");
        assert_eq!(text.styles, [2, 11, looks::QUIET], "of the first one only");
    }

    #[test]
    fn a_style_is_one_number() {
        let style = Style {
            bold: true,
            quiet: true,
            kind: Some(Kind::Keyword),
            ..Style::default()
        };
        assert_eq!(look(&style), looks::BOLD | looks::QUIET | 2 << 8);
        assert_eq!(look(&Style::default()), 0);
    }
}
