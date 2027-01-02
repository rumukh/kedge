//! What an agent has changed, and what was checked since then.
//!
//! A [`look`] says what a project looks like at some moment. Whatever is different between two looks, somebody has
//! changed. What the agent's own edits did is known anyway, and of each test, lint or build, somebody has written
//! down when it began and how it ended. From all of that, the [`rules`] find out who has changed what, and what has
//! changed since a check.
//!
//! They never judge, and they never say more than they know. So each of them has a case in the tests in which
//! something else would have been a wrong claim.

pub mod back;
mod caches;
pub mod clock;
pub mod compare;
pub mod contents;
pub mod disk;
pub mod git;
mod kinds;
pub mod log;
pub mod look;
mod net;
pub mod others;
pub mod report;
pub mod rules;
pub mod span;
pub mod state;
mod system;
pub mod undo;
pub mod watch;
pub mod words;
