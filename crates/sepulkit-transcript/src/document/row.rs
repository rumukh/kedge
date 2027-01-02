//! What the rows of a transcript are.

use std::sync::Arc;

use jiff::Timestamp;
use sepulkit_link::changes;

use crate::{
    call::{Detail, Known, Section, Status, Tool},
    drawings::Subject,
    gallery::{Gallery, Image, Kind},
    markdown::Block,
    parts::View,
    recording::Recording,
    rich::Rich,
};

/// Says which row it is. It stays the same for as long as the row exists, whatever happens to its
/// text and to the rows around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// A number of its own for each turn. Later turns can have smaller ones.
    pub(super) turn: u32,
    /// The same for the parts of a turn.
    pub(super) part: u32,
    pub(super) place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Place {
    Older,
    Prompt(u32),
    Block(u32),
    Line,
    Detail(Section, u32),
    /// The images of a call.
    Images,
    /// Those of all calls in a group.
    Strip,
    /// The same two for recordings.
    Recordings,
    AllRecordings,
    /// Something that an extension has drawn, see `parts`. If that's a block of code in a text, this
    /// has its number.
    Drawn(u32, u64),
    Question,
    Choice,
    Group,
    Footer,
    Working,
}

impl Key {
    /// For something that an extension has drawn outside of a chat. `place` tells it apart from the
    /// rest of that.
    pub(crate) fn of_part(place: u64) -> Self {
        Self {
            turn: 0,
            part: 0,
            place: Place::Drawn(0, place),
        }
    }

    pub(crate) fn turn(&self) -> u32 {
        self.turn
    }

    pub(crate) fn part(&self) -> u32 {
        self.part
    }

    /// Whether it comes after all parts of its turn.
    pub(crate) fn is_end_of_turn(&self) -> bool {
        matches!(self.place, Place::Working | Place::Footer)
    }

    /// Whether both are in the same prompt, or in the same part of an answer.
    pub fn is_in_part_of(&self, other: &Self) -> bool {
        let part = |key: &Self| (key.turn, key.part, key.is_end_of_turn());
        part(self) == part(other)
    }

    /// The number of the block in its text.
    pub(super) fn block(&self) -> Option<u32> {
        match self.place {
            Place::Block(block) | Place::Drawn(block, _) => Some(block),
            _ => None,
        }
    }
}

/// What a row is in, together with rows above and below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frame {
    #[default]
    None,
    /// It's a part of what the user is asked.
    Question,
    /// An extension has drawn it. The first row says which one, and nothing in there can look as if
    /// it came from somebody else.
    Extension { is_last: bool },
}

/// One row of the list. It's cheap to copy.
#[derive(Clone, Debug)]
pub struct Row {
    pub key: Key,
    /// The space above it.
    pub gap: Gap,
    /// How far it's indented, because it belongs to something above it.
    pub level: u8,
    pub frame: Frame,
    /// What an extension has drawn here, or could draw.
    pub subject: Option<Arc<Subject>>,
    /// Somebody has to ask for that as soon as this row is visible.
    pub is_wanted: bool,
    pub content: Arc<Content>,
}

impl Row {
    /// Whether nothing has changed. Contents that say the same, but aren't the same object, count
    /// as different.
    pub fn is_same(&self, other: &Row) -> bool {
        self.key == other.key
            && self.gap == other.gap
            && self.level == other.level
            && self.frame == other.frame
            && self.is_wanted == other.is_wanted
            && self.subject == other.subject
            && Arc::ptr_eq(&self.content, &other.content)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Gap {
    /// It continues the box or the text above it.
    None,
    /// Between the lines of several calls.
    Tiny,
    /// Between texts that belong together, such as the items of a list.
    Small,
    /// Between paragraphs.
    Medium,
    /// Before headings and other things that start something new.
    Large,
    /// Before a new turn.
    Turn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Stands for the turns before the first one that's loaded.
    Older(Older),
    Prompt(Prompt),
    /// Text of a reply or of the model's thoughts.
    Block {
        block: Arc<Block>,
        is_thought: bool,
        /// Those that it names, as far as the host has found them. They're below its text, and large.
        images: Vec<Image>,
        /// The same, below the images.
        recordings: Vec<Recording>,
    },
    Line(Line),
    /// A part of an open call, or of what the user is asked about.
    Detail(Detail),
    /// What calls have returned that can be seen.
    Images(Gallery),
    /// The same for what can be heard.
    Recordings {
        recordings: Vec<Recording>,
        /// How many came before these. Whoever opens the calls sees all.
        hidden: usize,
    },
    /// The start of something that an extension has drawn.
    Drawn(Drawn),
    /// Something in there. It can have several texts.
    View(View),
    Question(Question),
    Choice(Choice),
    Note(Note),
    Failure(Failure),
    Footer(Footer),
    Working(Working),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Older {
    /// They're loaded when the user gets here.
    Waiting,
    Loading,
    Failed(String),
}

/// What started a turn, or a piece of it if it's long.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub text: Rich,
    /// Who wrote it, if it wasn't the user.
    pub author: Option<String>,
    pub at: Option<Timestamp>,
    pub is_first: bool,
    pub is_last: bool,
    /// Its first line started in the piece before.
    pub continues: bool,
    /// If it's in a block of code: whether it's the first and the last piece of that.
    pub code: Option<(bool, bool)>,
    /// They're below the text of this piece, and large.
    pub images: Vec<Image>,
    /// All of them, in the last piece.
    pub recordings: Vec<Recording>,
    /// The names of everything else that came with it, in the last piece.
    pub attachments: Vec<String>,
    /// If it's long: what a click on its last line does.
    pub fold: Option<String>,
}

/// Something that the agent did, in one line. It can be opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub what: What,
    /// For a call.
    pub tool: Tool,
    pub title: Rich,
    /// The rest of the title, from this place on, is code.
    pub code: Option<usize>,
    /// If there's no room for all of the title, it loses its beginning. The name of a file is at the end of its
    /// path.
    pub keeps_end: bool,
    /// Why it isn't just done, or what else there's to say.
    pub note: String,
    /// It says something that nobody may miss, so all of its words are there. If there's no room for the note beside
    /// the title, it comes below that. Only code can still be cut.
    pub keeps_words: bool,
    pub time: Option<Time>,
    /// `None` if there's nothing more to see.
    pub is_open: Option<bool>,
}

impl Line {
    /// See [`What::Outcome`].
    pub fn is_outcome(&self) -> bool {
        matches!(self.what, What::Outcome { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Thought {
        is_over: bool,
    },
    Call(Status),
    Group {
        /// The agent may still add something to it.
        is_live: bool,
        has_problem: bool,
    },
    /// What has come of a turn, or of a single file or check in there.
    Outcome {
        tone: changes::Tone,
        /// Otherwise, Sepulkit is still finding it out.
        is_known: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Time {
    /// In milliseconds.
    Took(i64),
    Since(Timestamp),
}

/// Whose drawing this is.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    pub extension: String,
    /// If it's a block of code: whether the user sees the code instead.
    pub shows_code: Option<bool>,
}

/// The start of what the user is asked. The next rows say what exactly it's about, and
/// [`Choice`] comes last.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// What the agent wants to do, in general.
    pub title: String,
    /// The device where that would happen, if it's another one.
    pub device: Option<String>,
    /// Why it isn't just done.
    pub reason: Rich,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub turn: String,
    pub call: String,
    /// The same as in [`Question`]. That can be far above this, and here it's always visible.
    pub device: Option<String>,
    /// Somebody else has to answer.
    pub is_view_only: bool,
    /// Besides yes and no, there's a yes to everything from now on.
    pub offers_all: bool,
    pub known: Known,
    /// The answer that's on its way to the host.
    pub answer: Option<bool>,
    /// Why the last answer didn't get there.
    pub problem: Option<String>,
}

impl Choice {
    /// Whether the user can answer: everything is there, and no answer is on its way.
    pub fn is_open(&self) -> bool {
        self.answer.is_none() && self.known != Known::Coming && !self.is_view_only
    }

    /// Whether it's worth trying once more to load what this is about.
    pub fn can_load(&self) -> bool {
        self.answer.is_none() && self.known == Known::Failed
    }
}

/// Something that the host says.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: Rich,
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub turn: String,
    pub text: Rich,
    pub way: Way,
    /// The user has chosen to go on, and the host hasn't answered yet.
    pub is_resuming: bool,
    /// Why that didn't work.
    pub problem: Option<String>,
}

/// How it can go on after a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// It has gone on already.
    Over,
    /// Only with another prompt.
    Prompt,
    /// Only with full control, and the user may only watch.
    Elsewhere,
    Resume,
    SignIn,
}

/// What a turn took, below everything else in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Footer {
    pub end: End,
    /// Such as the model, the time and the costs.
    pub parts: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Done,
    Stopped,
    Failed,
    /// The user has steered the agent, so its work goes on in the next turn.
    Steered,
    /// Nobody has stopped it. The note above says what's behind that.
    Unfinished,
}

/// The last row of a turn that isn't over.
#[derive(Clone, Debug, PartialEq)]
pub struct Working {
    pub turn: String,
    /// What the host says about it. Usually, that's nothing.
    pub activity: Option<String>,
    pub since: Option<Timestamp>,
    /// It waits for an answer from the user.
    pub asks: bool,
    /// The same, but somebody else has to answer.
    pub is_view_only: bool,
    /// The user wants it to stop, and it hasn't stopped yet.
    pub is_stopping: bool,
    /// Whether there's a button for that. The app may have one somewhere else.
    pub has_stop: bool,
    /// Why that didn't work.
    pub problem: Option<String>,
}

impl Content {
    /// The text that can be selected. Tables and views have none here, because they have several.
    pub fn text(&self) -> Option<&Rich> {
        match self {
            Self::Prompt(prompt) => Some(&prompt.text),
            Self::Block { block, .. } => block.text(),
            Self::Line(line) => Some(&line.title),
            Self::Detail(detail) => match detail {
                Detail::Caption(text)
                | Detail::Code { text, .. }
                | Detail::Note(text)
                | Detail::Problem(text)
                | Detail::Want(_, text)
                | Detail::Change(text)
                | Detail::Quote(text)
                | Detail::Means(text) => Some(text),
                Detail::Diff { piece, .. } => Some(&piece.text),
                Detail::Undo(offer) => offer.state.text(),
                Detail::Fold(_) | Detail::Toggle { .. } => None,
            },
            Self::Question(question) => Some(&question.reason),
            Self::Note(note) => Some(&note.text),
            Self::Failure(failure) => Some(&failure.text),
            Self::View(_)
            | Self::Drawn(_)
            | Self::Images(_)
            | Self::Recordings { .. }
            | Self::Older(_)
            | Self::Choice(_)
            | Self::Footer(_)
            | Self::Working(_) => None,
        }
    }

    /// The images in there, if there are any, and how they're shown.
    pub fn images(&self) -> Option<(Kind, &[Image])> {
        match self {
            Self::Images(gallery) => Some((gallery.kind, &gallery.images)),
            Self::Prompt(Prompt { images, .. }) | Self::Block { images, .. }
                if !images.is_empty() =>
            {
                Some((Kind::Large, images))
            }
            _ => None,
        }
    }

    /// The recordings in there.
    pub fn recordings(&self) -> &[Recording] {
        match self {
            Self::Recordings { recordings, .. }
            | Self::Prompt(Prompt { recordings, .. })
            | Self::Block { recordings, .. } => recordings,
            _ => &[],
        }
    }

    /// How many others came before these.
    pub fn hidden_recordings(&self) -> usize {
        match self {
            Self::Recordings { hidden, .. } => *hidden,
            _ => 0,
        }
    }

    /// Whether its text only stands for the images and recordings that are there. Then nobody has to see it.
    pub fn is_only_images(&self) -> bool {
        match self {
            Self::Block {
                block,
                images,
                recordings,
                ..
            } => {
                let found = images.len() + recordings.len();
                block.is_images && found == block.images.len() && block.markers.is_empty()
            }
            Self::Images(_) | Self::Recordings { .. } => true,
            _ => false,
        }
    }
}
