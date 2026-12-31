//! Checks the TypeScript of an extension and turns it into JavaScript.
//!
//! The type checker is `tsrs`, a port of Microsoft's compiler. It keeps all its memory until the
//! process ends, and some legal types make it use gigabytes. So it runs in a process of its own
//! with limits, which does one job and ends. Nothing in here touches the disk or starts a program.

mod check;
mod hints;

pub use check::build;

/// What an extension can import. Its code is checked against this and ECMAScript's own library, and
/// nothing else.
pub const TYPES: &str = include_str!("../../sepulkit-extensions/api/sepulkit.d.ts");
