//! Starts Kedge's host, keeps it running, and changes it to other versions.
//!
//! The supervisor is a small program of its own, so that it lives on when a host ends. It has no
//! part in the work of the host. `docs/design.md` describes how a change works.

pub mod files;
pub mod machine;
pub mod message;
pub mod state;
