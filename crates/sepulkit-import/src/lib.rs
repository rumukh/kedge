//! Brings sessions from the GitHub Copilot desktop app and the Copilot CLI into Sepulkit.
//!
//! Sepulkit gets a copy. Copilot's own files are only ever read, and in a way that never gets in the
//! way of Copilot, which may be using them at the same moment.
//!
//! # How a host uses it
//!
//! 1. [`Importer::new`] when it starts, and [`Importer::set_models`] when it knows them.
//! 2. [`Importer::list`] says at once which sessions there are. Those that Sepulkit already has are
//!    in the [store](sepulkit_store::Store) as well, with the same ID.
//! 3. [`Importer::start`] does the same in the background, and imports all of them, the newest
//!    first. With [`Background::look_again`], it gets what has been added since then.
//! 4. When the user opens one, [`Importer::look_at`] says whether something is missing. If so,
//!    [`Importer::recent`] has the end of the session in less than a second, and
//!    [`Importer::import`] gets all of it before all others.
//! 5. [`Importer::leave_out`] before the user deletes one. Otherwise it comes back.
//! 6. [`Starters`] knows who has started which session. After each list, [`Starters::take_news`] says for
//!    which ones that's new. For those of the CLI, somebody has to look with [`Importer::begun`] while it runs.
//!
//! All calls block. A session that's [open](sepulkit_store::Store::session) can't be imported again
//! until it's closed.
//!
//! An imported session is like any other, with a few additions:
//!
//! - [`Source::of`] says where it comes from and what's missing in it.
//! - Its [branches](sepulkit_store::Reader::branches) are what its sub-agents did, and what Copilot
//!   doesn't have any more, usually because the user went back there.
//!   [`Store::branch`](sepulkit_store::Store::branch) opens them.
//! - If a prompt was written by another agent or an automation, its `extra` has something like
//!   `{"from": {"kind": "agent", "name": "…"}}`. The name may be `null`.
//! - When the user goes on with it, the model gets what
//!   [`Adoption`](sepulkit_core::agent::Adoption) says. That includes the folder in which Copilot has
//!   more files about the session, such as its plan. They aren't imported.
//!
//! # What an import does
//!
//! See the modules `convert` for what becomes what, `import` for what happens the second time, and
//! `journal` and `files` for how the logs are read.

mod attempts;
mod background;
mod begun;
mod calls;
mod choice;
mod convert;
mod copilot;
mod database;
mod event;
mod files;
mod import;
mod importer;
mod journal;
mod log;
mod memory;
mod names;
mod priority;
mod published;
mod recent;
mod starters;
mod words;
mod workspace;

use std::{collections::BTreeMap, io, path::PathBuf};

use sepulkit_core::{agent::ModelChoice, id::SessionId, model::ModelInfo, time::Timestamp};
use sepulkit_store::{SessionInfo, StoreError};
use serde::{Deserialize, Serialize};

pub use self::{
    background::{Background, News},
    begun::{AGENT_SESSION, Beginnings, Begun},
    calls::{answered, is_question},
    copilot::{Client, Stamp, home},
    importer::Importer,
    log::{Log, LogPlace},
    recent::Recent,
    starters::{Starter, Starters},
};
use self::{choice::Choice, copilot::Listed, journal::JournalError};

/// The value of [`Source::from`].
pub const COPILOT: &str = "copilot";

/// What [`Importer::list`] has found.
#[derive(Clone, Debug, Default)]
pub struct List {
    /// The one that changed last comes first.
    pub sessions: Vec<Found>,
    /// What couldn't be read apart from single sessions, in words for the user.
    pub problems: Vec<String>,
}

/// A session that Copilot has.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The ID that it has in Sepulkit, or will have. If Sepulkit has several [copies](Source::copy),
    /// it's the one of the newest.
    pub id: SessionId,
    /// Its name in Copilot, see [`Source::name`].
    pub name: String,
    /// Empty if it has none. Once it's imported, it has the start of the first prompt as its title.
    pub title: String,
    /// Where it worked. The folder may not exist any more.
    pub folder: PathBuf,
    pub created: Timestamp,
    pub changed: Timestamp,
    /// In the desktop app. The import only says so, and does nothing with it.
    pub is_archived: bool,
    /// `None` if nobody knows one.
    pub project: Option<Project>,
    /// It never had one. Its folder is only for this session, somewhere in Copilot's own.
    pub is_chat: bool,
    /// Missing if it was the user, or if nobody knows.
    pub started_by: Option<Starter>,
    pub client: Client,
    /// The size of its log, in bytes.
    pub size: u64,
    /// The user doesn't want it in Sepulkit, see [`Importer::leave_out`].
    pub is_left_out: bool,
    /// Somebody is importing it right now, so nobody can open it.
    pub is_running: bool,
    pub state: FoundState,
}

/// What a session belongs to: a repository, also if the session had a worktree of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// The main checkout. It may not exist any more.
    pub folder: PathBuf,
    /// As the user calls it.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundState {
    /// Sepulkit doesn't have it yet.
    New,
    /// Sepulkit has it, but Copilot may have more by now.
    Outdated,
    /// Sepulkit has everything.
    Imported,
    /// The last import didn't work. This says why, in words for the user. It's worth another try
    /// when Copilot has changed something.
    Failed(String),
}

/// How far an import is, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    /// It can grow while Copilot is working.
    pub total: u64,
}

/// The result of [`Importer::import`].
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    /// The session that has everything now. It isn't the one that was asked for if it's
    /// [a copy](What::Copied).
    pub session: SessionId,
    pub what: What,
    pub totals: Totals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    New,
    /// It was there, and now it has more.
    Updated,
    /// There was nothing new.
    Unchanged,
    /// The user has gone on with the session in Sepulkit, and with the original in Copilot. So there
    /// are two of them now.
    Copied,
}

/// Where a session comes from. It's in [`SessionInfo::extra`].
///
/// This is stored, so it may only grow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// The program. So far only `copilot`.
    pub from: String,
    /// The ID that the session has there.
    pub name: String,
    pub client: Client,
    /// The title that it had there. If it's another one now, the user has changed it in Sepulkit.
    #[serde(default)]
    pub title: String,
    /// Whether it was archived in the desktop app.
    #[serde(default)]
    pub is_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    /// See [`Found::is_chat`].
    #[serde(default)]
    pub is_chat: bool,
    /// Zero, unless the user went on with a session in both programs. Then this is the number of
    /// the copy.
    #[serde(default)]
    pub copy: u32,
    /// The original, if it's a copy that the user has made in Copilot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// When the last thing that was imported happened. If the session has changed later, the user
    /// has gone on with it in Sepulkit.
    #[serde(default)]
    pub changed: Timestamp,
    #[serde(default)]
    pub totals: Totals,
    /// The log as it was, and the [revision](import::REVISION) of the import.
    #[serde(default)]
    stamp: Stamp,
    #[serde(default)]
    version: u32,
    /// See [`Listed::is_uncertain`].
    #[serde(default)]
    is_uncertain: bool,
    /// The user has gone on with it in Sepulkit, so no import changes it any more. Never saved.
    #[serde(skip)]
    has_gone_on: bool,
}

impl Source {
    /// Its name in [`SessionInfo::extra`].
    pub const KEY: &str = "import";

    /// `None` if the session wasn't imported.
    pub fn of(info: &SessionInfo) -> Option<Self> {
        let source = Self::deserialize(info.extra.get(Self::KEY)?).ok()?;
        Some(Self {
            has_gone_on: info.changed > source.changed,
            ..source
        })
    }

    /// Whether there's nothing new since then. A newer version of Sepulkit knew at least as much.
    fn is_up_to_date(&self, listed: &Listed) -> bool {
        let needed = match self.has_gone_on {
            true => import::VERSION,
            false => import::REVISION,
        };
        self.version >= needed && self.stamp == listed.stamp && self.agrees_with(listed)
    }

    /// About everything that isn't in the log, as far as one can tell.
    fn agrees_with(&self, listed: &Listed) -> bool {
        let is_same = self.title == listed.title
            && self.is_archived == listed.is_archived
            && self.project == listed.project;
        listed.is_uncertain || (is_same && !self.is_uncertain)
    }
}

/// What was in a session with all of its sub-agents, and what's missing in the copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    /// The lines of the log that could be read.
    pub events: u64,
    pub turns: u64,
    pub replies: u64,
    pub calls: u64,
    pub notes: u64,
    /// How often Copilot has replaced the older part of the conversation by a summary.
    pub summaries: u64,
    /// How often an image is shown.
    pub images: u64,
    /// The sub-agents. Each has a [branch](sepulkit_store::Branch).
    pub agents: u64,

    // What's missing.
    /// Lines that nobody can read, because they're damaged or much too long.
    pub unreadable: u64,
    /// Values that aren't what they should be. The rest of the event is there.
    pub surprises: u64,
    /// Replies with nothing but encrypted thinking.
    pub empty_replies: u64,
    /// Calls that were interrupted, so nobody knows what they did.
    pub calls_without_result: u64,
    /// Results that came when nobody expected them any more.
    pub late_results: u64,
    pub images_missing: u64,
    /// How many events of each kind mean nothing to Sepulkit.
    pub left_out: BTreeMap<String, u64>,
}

impl Totals {
    /// What isn't in the copy although it was in the session, in words for the user. `None` if
    /// nothing is missing.
    pub fn missing(&self) -> Option<String> {
        words::missing(self)
    }
}

/// The models that Sepulkit can use.
#[derive(Clone, Debug, Default)]
pub(crate) struct Models(Vec<ModelInfo>);

impl Models {
    /// If it isn't one of them, the user has to choose another one before going on.
    fn choose(&self, choice: &Choice) -> ModelChoice {
        let effort = choice.effort.clone();
        match self.0.iter().find(|info| info.id == choice.model) {
            Some(info) => {
                let effort = effort.filter(|effort| info.efforts.contains(effort));
                ModelChoice::new(info, effort, choice.long_context)
            }
            None => ModelChoice {
                effort,
                long_context: choice.long_context,
                ..ModelChoice::unknown(&choice.model)
            },
        }
    }
}

/// Why something didn't work, in words for the user. It never affects other sessions.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("Copilot doesn't have this session any more.")]
    NotFound,
    #[error("There's no conversation in this session.")]
    Empty,
    #[error("This session is open in Sepulkit. It can be updated once it's closed.")]
    InUse,
    #[error("Copilot keeps changing what it has already written. Try again later.")]
    Changing,
    #[error("A newer version of Sepulkit has imported this session.")]
    Newer,
    #[error("The import was stopped.")]
    Stopped,
    #[error(
        "Sepulkit has ended several times while it was importing this session. So it only tries that \
         again when you want it to, for example when you open it."
    )]
    TooManyAttempts,
    #[error("Copilot's files can't be read: {0}")]
    Read(#[source] io::Error),
    #[error("An image can't be saved: {0}")]
    Save(#[source] io::Error),
    #[error("{0}")]
    Store(#[source] StoreError),
}

impl ImportError {
    /// Whether another try is only worth it when Copilot has changed something. Everything else
    /// may be over in a moment, for example if the disk was full.
    fn is_lasting(&self) -> bool {
        use StoreError::Damaged;
        matches!(self, Self::Empty | Self::Newer | Self::Store(Damaged(_)))
    }
}

impl From<io::Error> for ImportError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            _ => Self::Read(error),
        }
    }
}

impl From<JournalError> for ImportError {
    fn from(error: JournalError) -> Self {
        match error {
            JournalError::Changed => Self::Changing,
            JournalError::Disk(error) => error.into(),
        }
    }
}

impl From<StoreError> for ImportError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::AlreadyOpen => Self::InUse,
            error => Self::Store(error),
        }
    }
}
