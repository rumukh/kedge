//! Everything about extensions in the host: checking and publishing them, running them, going back
//! to an older version, and what agents and users can do with them.
//!
//! `docs/design.md` has the whole picture. In short, [`Extensions`] knows which version of each
//! extension counts. A version only runs while somebody needs it, in a process of its own.

mod changes;
mod fetch;
mod manager;
mod positions;
mod process;
mod publish;
mod runner;
mod secrets;
mod wishes;

pub use manager::{Extensions, Host, Manner, PanelKey, Parts, Place, Programs, Suggestion};
pub use publish::{Prepared, Published};
pub use runner::{Rows, Trouble};

/// What an extension can import from `kedge`, for authors and for the type checker.
pub const TYPES: &str = include_str!("../api/kedge.d.ts");
