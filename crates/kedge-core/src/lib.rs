//! Types that all parts of Kedge share.
//!
//! - [`message`]: a conversation, independent of any model API.
//! - [`model`]: what a model provider has to do.
//! - [`tool`]: what an agent tool has to do.
//!
//! Nothing in this crate reads files, starts programs or uses the network. The agent loop will
//! live here too, as a state machine: events in, actions out.

pub mod blob;
pub mod id;
pub mod message;
pub mod model;
pub mod tool;
