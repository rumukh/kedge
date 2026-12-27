//! How conversations are shown in Kedge's desktop app.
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
//! [`Want`](want::Want) for the app.
//!
//! Whatever comes from a model, a file or a command goes through [`safe`] first, so that it can't
//! look different from what it is.

pub mod call;
pub mod code;
pub mod contents;
pub mod diff;
pub mod document;
pub mod guard;
pub mod link;
pub mod markdown;
pub mod rich;
pub mod safe;
pub mod scroll;
pub mod select;
pub mod spot;
pub mod want;
pub mod words;

/// It's only there on Windows for now, see the manifest.
#[cfg(any(windows, kedge_look))]
pub mod view;

#[cfg(test)]
mod random;
#[cfg(test)]
#[path = "../examples/sample/mod.rs"]
mod sample;
