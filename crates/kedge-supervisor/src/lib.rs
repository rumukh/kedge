//! Starts Kedge's host, keeps it running, and changes it to other versions.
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

pub mod client;
pub mod files;
pub mod link;
pub mod machine;
pub mod message;
pub mod platform;
pub mod run;
pub mod start;
pub mod state;
pub mod version;
