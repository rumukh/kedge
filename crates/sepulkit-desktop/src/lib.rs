//! Sepulkit's desktop app.
//!
//! The window is only a client. Everything that matters lives in the [host](host), so nothing is
//! lost if the app ends, and no agent stops. What only the app knows is small: drafts, and what
//! the window looked like.
//!
//! Everything that decides something is plain Rust that needs no window. The window itself is in
//! [`view`]. It's made for Windows, and only a preview on Linux and macOS.
//!
//! The Android app uses the rest of this without the feature `view`.

pub mod automations;
pub mod background;
#[cfg(feature = "view")]
pub mod change;
pub mod devices;
#[cfg(feature = "view")]
pub mod finder;
pub mod folder;
pub mod host;
pub mod image_file;
pub mod key;
pub mod link;
pub mod memory;
pub mod mentions;
pub mod message;
pub mod note;
pub mod notice;
pub mod outbox;
#[cfg(feature = "view")]
pub mod program;
pub mod sessions;
pub mod settings;
pub mod several;
#[cfg(feature = "view")]
pub mod single;
#[cfg(feature = "view")]
pub mod sound;
pub mod store;
pub mod theme;
pub mod update;
#[cfg(feature = "view")]
pub mod view;
pub mod waiting;
pub mod words;
pub mod work;
pub mod zoom;
