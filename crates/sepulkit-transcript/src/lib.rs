//! How conversations are shown in Sepulkit's desktop app.
//!
//! ```text
//! ChatState ──> document ──> rows ──> scroll ──> view ──> the screen
//!   (AHP)       markdown, call,       which are   GPUI       │
//!               diff, code            visible                │
//!                   ▲                                        ▼
//!                   └──────── what the user opens <──── mouse, keyboard ──> Want
//! ```
//!
//! A [`document`] is a chat as a flat list of rows. It compares each new state of the chat with
//! the one before, and says which rows have changed. [`scroll`] finds out which of them are
//! visible and where, [`select`] what a selection copies, and [`guard`] when an approval counts.
//! All of that needs no window. The view draws, and turns what the user does into a
//! [`Want`](want::Want) for the app. Without the feature `view`, everything else is still there, for
//! programs that draw it in another way.
//!
//! What extensions draw comes as a tree of [`parts`], and becomes rows, too: the views of their tools
//! and code that they draw, see [`drawings`], but also whole panels, which have nothing to do with a
//! chat.
//!
//! Whatever comes from a model, a file or a command goes through [`safe`] first, so that it can't
//! look different from what it is.

pub mod call;
pub mod code;
pub mod contents;
pub mod diff;
pub mod document;
pub mod drawings;
pub mod find;
pub mod gallery;
pub mod guard;
pub mod link;
pub mod markdown;
pub mod parts;
pub mod pixels;
pub mod recording;
pub mod rich;
pub mod scroll;
pub mod select;
pub mod spot;
pub mod undo;
#[cfg(feature = "view")]
pub mod view;
pub mod want;
pub mod words;

pub use sepulkit_text::{safe, sentence};

#[cfg(test)]
mod random;
#[cfg(test)]
#[path = "../examples/sample/mod.rs"]
mod sample;
