//! The background process that runs all agents of a user on one machine.
//!
//! Clients talk to it through the Agent Host Protocol (AHP) 1.1, see [`connection`] for what they
//! can ask and `sepulkit_link::extension` for what Sepulkit adds. Every message ends up with whoever
//! owns what it's about:
//!
//! - [`session`]: one thread for each open session, with its agent. [`sessions`] knows them all.
//! - [`imports`]: the sessions that other programs have recorded.
//! - [`branches`]: the chats of sub-agents, which can only be read.
//! - [`automations`]: prompts that start by themselves.
//! - [`extensions`]: programs in TypeScript that change Sepulkit while it runs.
//! - [`shared`]: the channels that belong to no session. [`notices`]: what needs the user.
//! - [`hub`]: who gets which message, in which order, and what a client has missed.
//! - [`devices`]: the other devices that may connect, and [`network`]: how they get in.
//!   [`take_back`]: what ends when one of them loses its rights.
//! - [`handover`]: how it goes on in another version of Sepulkit. [`updates`]: how another device gets
//!   this one to the latest release.
//! - [`said`]: finds what was said in all conversations.
//! - [`web`]: what agents and users look up.
//!
//! [`show`] and [`prompts`] translate between Sepulkit's agent and AHP.
//!
//! A crash at any moment loses nothing that a client was told about, because agents save every
//! step before anyone hears of it. When the host starts again, unfinished sessions go on.

mod ask;
mod automations;
mod branches;
mod catalogue;
mod chats;
mod choices;
mod connection;
mod content;
mod costs;
mod customizations;
mod devices;
mod extensions;
mod files;
mod finder;
mod handover;
mod heir;
mod history;
mod host;
mod hub;
mod imports;
mod keys;
mod log;
mod models;
mod names;
mod network;
mod notices;
mod once;
mod program;
mod prompts;
mod rpc;
mod said;
mod session;
mod sessions;
mod settings;
mod shared;
#[doc(hidden)]
pub mod show;
mod sign_in;
mod sources;
mod start;
mod take_back;
mod tools;
mod updates;
mod web;
mod websocket;

use std::{path::PathBuf, sync::Arc, time::Duration};

use sepulkit_core::{agent::Limits, model::ModelProvider, tool::Tool};
pub use sepulkit_extensions::Programs;
use sepulkit_instructions::UserFolders;
use sepulkit_tools::{Access, Commands, Locks, Ongoing};

pub use self::{
    keys::{Offer, Open},
    program::{key_files, main, offers},
    settings::for_strangers,
    sign_in::{Account, SignedIn, User},
    sources::Source,
    start::{main_with, main_with_check},
    web::Search,
};

/// What a host works with. Tests use others.
pub struct Parts {
    /// Those of GitHub Copilot.
    pub models: Arc<dyn ModelProvider>,
    /// Where else models come from.
    pub sources: Vec<Source>,
    /// Whose models the user can have with a key.
    pub offers: Vec<Offer>,
    /// The user's account at GitHub.
    pub account: Arc<dyn Account>,
    pub search: Arc<dyn Search>,
    /// What users should know while they wait for the first list of models.
    pub first_use: &'static str,
    /// Without the one for extensions, which comes last.
    pub tools: Vec<Arc<dyn Tool>>,
    /// What the tools have left in the background.
    pub ongoing: Ongoing,
    /// Who knows which commands are locked in.
    pub locks: Arc<Locks>,
    /// What runs commands, in words for a model.
    pub shell: &'static str,
    /// Sepulkit's own programs that build and run extensions.
    pub programs: Programs,
    /// What extensions can do with files and programs, as far as the user has allowed it.
    pub access: Access,
    /// For the commands with which automations look whether there's something to do.
    pub commands: Commands,
    /// What time it is, for automations.
    pub clock: Clock,
    /// How often automations look at the clock at least. The computer may have slept.
    pub look_at_clock: Duration,
    /// Where the user's own instructions and skills are.
    pub user_folders: UserFolders,
    /// The folder of GitHub Copilot's own programs. Their sessions are in the list, too. `None` if
    /// there's none on this computer.
    pub copilot: Option<PathBuf>,
    /// Called with [`UserFolders::files`] after each start of a turn, because the user may have
    /// linked other files by then. It may block for some milliseconds.
    pub protect: Protect,
    /// Called whenever it's likely that a tool is needed soon. It has to return at once.
    pub warm_up: WarmUp,
    /// Called now and then. Deletes what nobody needs any more of what agents have thrown away. It can take
    /// some time.
    pub clean: Clean,
    /// How patient agents are, among other things.
    pub limits: Limits,
    /// A session that nobody watches is closed after this long without work.
    pub linger: Duration,
    /// Before Sepulkit changes to another version, commands that are running get this long. After
    /// that, the user is asked about them.
    pub patience: Duration,
    /// A command in the background is stopped if it has done hardly anything for this long, and
    /// nothing has happened in its session either.
    pub forget: Duration,
    /// If the agent waits for a command in the background that has done hardly anything for this long,
    /// it has to look whether that still works, and doesn't wait for it any longer.
    pub silence: Duration,
    /// The same if it still goes on this long after its limit, whatever it does.
    pub overtime: Duration,
    /// How long images and the like stay on the disk after the last session that had them.
    pub keep_content: Duration,
}

/// What users get.
pub const LINGER: Duration = Duration::from_secs(60);
pub const PATIENCE: Duration = Duration::from_secs(60);
pub const FORGET: Duration = Duration::from_secs(24 * 3600);
pub const SILENCE: Duration = Duration::from_secs(15 * 60);
pub const OVERTIME: Duration = Duration::from_secs(3600);
pub const KEEP_CONTENT: Duration = Duration::from_secs(24 * 3600);
pub const LOOK_AT_CLOCK: Duration = Duration::from_secs(5);

pub type Protect = Box<dyn Fn(Vec<PathBuf>) + Send>;
pub type WarmUp = Box<dyn Fn() + Send + Sync>;
pub type Clean = Box<dyn Fn() + Send + Sync>;
pub type Clock = Box<dyn Fn() -> jiff::Timestamp + Send + Sync>;
