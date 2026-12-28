//! Puts together what Kedge ships. This crate isn't a part of that.

mod licences;
mod tools;

pub use licences::{Source, licences};
pub use tools::{fill_tools, licences_of_ripgrep, this_computer};
