//! How conversations are shown in Kedge's desktop app.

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
#[path = "../examples/sample/mod.rs"]
mod sample;
