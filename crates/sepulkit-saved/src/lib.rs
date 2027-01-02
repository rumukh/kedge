//! What an agent throws away, for whoever wants it back.
//!
//! Before a command runs, [`find`] looks for the files that would be gone for good, and [`Store`] keeps
//! them for two weeks. It doesn't matter if that's too many: after the command, only what's really gone
//! stays.
//!
//! Everything here blocks.

mod builds;
mod find;
mod git;
pub mod pattern;
mod store;
mod system;

pub use builds::{are_named_in, is_built};
pub use find::{File, Found, How, Loss, Names, find};
pub use store::{About, Back, Entry, Kept, LONGEST, NotSaved, Pending, Settled, Store};
pub use system::{Drives, RealDrives};
