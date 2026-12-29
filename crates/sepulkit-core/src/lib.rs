//! Types that all parts of Sepulkit share, and the agent loop.
//!
//! - [`message`]: a conversation, independent of any model API.
//! - [`model`]: what a model provider has to do.
//! - [`tool`]: what an agent tool has to do.
//! - [`agent`]: the loop, as a state machine.
//!
//! Nothing in this crate reads files, starts programs or uses the network.

pub mod agent;
pub mod blob;
pub mod id;
pub mod message;
pub mod model;
pub mod time;
pub mod tool;
