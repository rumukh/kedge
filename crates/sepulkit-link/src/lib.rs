//! How Sepulkit programs on one machine find each other and talk.
//!
//! - [`ask`]: a single question for a model, without a session.
//! - [`attention`]: what needs the user, for a phone in a pocket.
//! - [`automations`]: prompts that start by themselves.
//! - [`place`]: the folder of a host, and the name of its pipe.
//! - [`pipe`]: the local connection, which only the current user can open.
//! - [`extension`]: what Sepulkit adds to the Agent Host Protocol.
//! - [`extensions`]: the same for the extensions that agents and users write.
//! - [`client`]: what every client needs. It starts a host, reconnects and never loses a prompt.
//! - [`changes`]: what an agent has changed, and what was checked since then.
//! - [`choices`]: what a host only does by itself if the user wants to pay for it.
//! - [`devices`]: what a host says about the devices that may connect to it.
//! - [`files`]: names of files.
//! - [`frugal`]: sockets that still work when the system has no memory left for them.
//! - [`logs`]: what no log may have.
//! - [`memory`]: gives memory back to the system.
//! - [`mirror`]: the client's copy of what the host shows.
//! - [`names`]: what sessions and prompts are called, and their IDs.
//! - [`often`]: what happens again and again, for logs.
//! - [`pass`]: gives another process what's open in this one.
//! - [`remote`]: hosts on other devices.
//! - [`save`]: small files that several programs change.
//! - [`sources`]: models from somebody else than GitHub Copilot.
//! - [`text`]: text that comes from somewhere else.
//! - [`versions`]: what a host says about its version, and how it changes to another one.
//! - [`web`]: a search, and pages as text.
//! - [`when`]: times at which something happens by itself, in words and as cron expressions.
//! - [`work`]: which agent would get a prompt from a call of `sepulkit`.
//!
//! Host and clients speak AHP 1.1. On the pipe, every message is one line of JSON.

pub mod ask;
pub mod attention;
pub mod automations;
pub mod changes;
pub mod choices;
pub mod client;
pub mod devices;
pub mod extension;
pub mod extensions;
pub mod files;
pub mod frugal;
pub mod logs;
pub mod memory;
pub mod mirror;
pub mod names;
pub mod often;
pub mod pass;
pub mod pipe;
pub mod place;
pub mod remote;
pub mod save;
pub mod sources;
pub mod text;
pub mod versions;
pub mod web;
pub mod when;
#[cfg(windows)]
mod windows;
pub mod work;

/// Set for all commands of agents. They can do what the user can, but they can't widen what
/// they're allowed to do. So `sepulkit` doesn't let them approve anything, for example.
///
/// This is only against accidents and against agents that somebody has misled. A program that
/// removes the variable gets around it.
pub const AGENT_MARK: &str = "SEPULKIT_AGENT";

/// The ID of the session whose agent runs this command. The same in `sepulkit-tools`.
pub const SESSION_MARK: &str = "SEPULKIT_SESSION";

/// The time zone of whoever that agent works for, if somebody knows it. This computer may be in another
/// one. The same in `sepulkit-tools`.
pub const ZONE_MARK: &str = "SEPULKIT_TIME_ZONE";

/// The run of an automation that this command is for, by the ID of its prompt. If it gives some of that to
/// another agent, the [message](extension::MessageExtra::work) has this. So what the other one costs counts
/// for the automation, too. The same in `sepulkit-tools`.
pub const WORK_MARK: &str = "SEPULKIT_WORK";

/// The ID of the call that has started this command. If the command wants something of the host, that has the
/// right of whoever has set the call going. The same in `sepulkit-tools`.
pub const CALL_MARK: &str = "SEPULKIT_CALL";

/// Set for a command that stays in the background as a server. It's the path of a folder that this command can
/// make for itself, and that goes with it. As long as there's a file `starting` in it, the call of the agent waits:
/// a minute at most, or as many seconds as the file says. The same in `sepulkit-tools`.
pub const SERVER_MARK: &str = "SEPULKIT_SERVER";

/// Set for all commands of agents. It's the path of a file, and in each line, a command can write the path of an
/// image there. The agent sees these together with the result of its call. The folder of the file may not be there
/// yet. The same in `sepulkit-tools`.
pub const IMAGES_MARK: &str = "SEPULKIT_IMAGES";

/// Set for `sepulkit web` of an agent in a folder that the user doesn't trust. Then it only goes to addresses that
/// aren't in the user's own network, as what's locked in does. The same in `sepulkit-tools`.
pub const FAR_MARK: &str = "SEPULKIT_ONLY_FAR";

/// Set for `sepulkit update` if the host runs it for another device, see [`versions::Asked`].
pub const UPDATE_MARK: &str = "SEPULKIT_UPDATE";
