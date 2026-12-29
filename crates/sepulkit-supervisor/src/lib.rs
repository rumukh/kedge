//! Starts Sepulkit's host, keeps it running, and changes it to other versions.
//!
//! The supervisor is a small program of its own, so that it lives on when a host ends. It has no
//! part in the work of the host. `docs/design.md` describes how a change works.
//!
//! - [`version`]: the versions on the disk, side by side.
//! - [`state`]: which one counts, and how far a change is.
//! - [`machine`]: decides what to do, without doing anything.
//! - [`run`]: does it.
//! - [`message`]: what supervisor, hosts and clients tell each other.
//! - [`link`]: the host's side of that, and [`client`] the one of everybody else.
//! - [`start`]: starts a supervisor if there's none.
//! - [`launch`]: the programs with a path that never changes.
//! - [`by_hand`]: the way back that always works.
//! - [`update`]: the way to the latest release.
//! - [`autostart`]: starting with Windows.

pub mod autostart;
pub mod by_hand;
pub mod client;
pub mod files;
pub mod launch;
pub mod link;
pub mod machine;
pub mod message;
pub mod platform;
pub mod run;
pub mod start;
pub mod state;
pub mod update;
pub mod version;
