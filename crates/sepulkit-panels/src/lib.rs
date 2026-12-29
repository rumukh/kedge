//! What Sepulkit's desktop app shows of extensions.
//!
//! The code of an extension runs in the host. All that comes from there is data, and all that goes
//! back is what the user has done. So nothing in here ever waits for an extension.

pub mod area;
mod ask;
pub mod commands;
mod extensions;
#[cfg(test)]
mod fake;
mod field;
mod given;
mod held;
pub mod keys;
mod look;
pub mod manage;
mod menu;
mod outgoing;
mod panel;
mod pressed;

pub mod door;
pub mod reader;
pub mod still;

pub use area::Area;
pub use extensions::{Extensions, News, PanelName};
pub use held::Held;
