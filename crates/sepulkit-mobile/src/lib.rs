//! The half of the Android app that decides.
//!
//! ```text
//!   Kotlin: screens, typing, notifications         Rust: this crate
//!                                 ── Order ──>   one task that owns
//!      draws what it was told                     everything there is
//!                                 <── Show ───   to know
//! ```
//!
//! Neither half ever waits for the other one. Kotlin says what the user wants with an
//! [`Order`](message::Order), and whatever is different after that comes back as a
//! [`Show`](message::Show). So typing and scrolling don't depend on anything in here.
//!
//! Most of what decides something is the same as in the desktop app, and comes from there: the
//! connections, the list of sessions, and the rows of a conversation. This crate has what a phone
//! does in its own way.
//!
//! - [`message`]: what the two halves tell each other.
//! - [`rows`]: the rows of a conversation, the way in which Kotlin gets them.
//! - [`talk`]: one conversation.
//! - [`panel`]: a panel of an extension.
//! - [`parts`]: what extensions draw, in panels and in conversations.
//! - [`list`]: the list of sessions.
//! - [`bell`]: what's worth a notification.
//! - [`pictures`]: the images of conversations.
//! - [`phone`]: the task that has all of it.

pub mod bell;
mod desk;
pub mod list;
pub mod message;
mod pace;
pub mod panel;
pub mod parts;
pub mod phone;
pub mod pictures;
pub mod rows;
pub mod talk;

#[cfg(target_os = "android")]
mod android;
