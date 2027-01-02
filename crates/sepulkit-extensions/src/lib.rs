//! Everything about extensions in the host: checking and publishing them, running them, going back
//! to an older version, and what agents and users can do with them.
//!
//! `docs/design.md` has the whole picture. In short, [`Extensions`] knows which version of each
//! extension counts. A version only runs while somebody needs it, in a process of its own.

mod changes;
mod fetch;
mod guide;
mod input;
mod manager;
mod news;
mod owner;
mod pictures;
mod positions;
mod process;
mod publish;
mod runner;
mod secrets;
mod servers;
mod tool;
mod wishes;

pub use manager::{
    Cost, Extensions, Host, Manner, PanelKey, Parts, Place, Programs, Running, Suggestion,
};
pub use news::News;
pub use publish::{Look, Prepared, Published, Unfit};
pub use runner::{Rows, Trouble};
pub use secrets::{ARE_PLAIN as HAS_PLAIN_SECRETS, FILES as SECRET_FILES, KEY_FILES, Secrets};
pub use sepulkit_extension_messages::SecretNeed;
pub use tool::{Ext, called_tool, plain_title};

/// What an extension can import from `sepulkit`, for authors and for the type checker.
pub const TYPES: &str = include_str!("../api/sepulkit.d.ts");
