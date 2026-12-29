//! Puts together what Sepulkit ships. This crate isn't a part of that.

mod licences;
pub mod release;
mod tools;
mod version;

pub use licences::{Source, licences};
pub use tools::{fill_tools, licences_of_ripgrep, this_computer};
pub use version::{Build, FOR_THIS_COMPUTER, Files, licences_of_sepulkit};
