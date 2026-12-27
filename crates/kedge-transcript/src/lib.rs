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
pub mod words;

#[cfg(test)]
#[path = "../examples/sample/mod.rs"]
mod sample;
