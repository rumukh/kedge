//! Kedge's desktop app.
//!
//! The window is only a client. Everything that matters lives in the [host](host), so nothing is
//! lost if the app ends, and no agent stops. What only the app knows is small: drafts, and what
//! the window looked like.
//!
//! Everything that decides something is plain Rust, so it's tested on every system. The window
//! itself, `view`, only exists on Windows so far, because GPUI needs a crate elsewhere whose
//! licence the owner hasn't decided about.

pub mod change;
pub mod finder;
pub mod host;
pub mod key;
pub mod link;
pub mod message;
pub mod note;
#[cfg(windows)]
pub mod program;
pub mod sessions;
pub mod settings;
pub mod single;
pub mod store;
pub mod update;
#[cfg(windows)]
pub mod view;
pub mod words;
pub mod work;
