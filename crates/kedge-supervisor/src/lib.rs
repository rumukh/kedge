//! Starts Kedge's host, keeps it running, and changes it to other versions.
//!
//! The supervisor is a small program of its own, so that it lives on when a host ends. It has no
//! part in the work of the host. `docs/design.md` describes how a change works.
//!
//! - [`version`]: the versions on the disk, side by side.
//! - [`state`]: which one counts, and how far a change is.
//! - [`machine`]: decides what to do, without doing anything.
//! - [`message`]: what supervisor, hosts and clients tell each other.

pub mod files;
pub mod machine;
pub mod message;
pub mod platform;
pub mod state;
pub mod version;
