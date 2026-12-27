//! The prompt editor.

// Only the view uses most of this, and for now there's no view on Linux and macOS.
#![cfg_attr(not(windows), allow(dead_code))]

mod boundaries;
mod clean;
mod code;
mod content;
mod desk;
mod document;
mod field;
mod fragment;
mod history;
mod html;
mod images;
mod layout;
mod lists;
mod markdown;
mod suggest;
#[cfg(test)]
mod testing;
mod text;
#[cfg(windows)]
mod view;

pub use content::{Draft, File, Image, Part, Prompt, Session};
pub use desk::{Destination, Outgoing};
pub use field::Event;
pub use suggest::{Choice, Query, Suggestion, Trigger};
#[cfg(windows)]
pub use view::{Editor, init, init_for_tests};
