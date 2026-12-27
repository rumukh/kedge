//! What Kedge's desktop app shows of extensions.
//!
//! The code of an extension runs in the host. All that comes from there is data, and all that goes
//! back is what the user has done. So nothing in here ever waits for an extension.

mod field;
mod given;
mod look;
mod menu;
mod outgoing;
mod panel;

pub mod door;
pub mod reader;

pub use panel::{Event, Panel};