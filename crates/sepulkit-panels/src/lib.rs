//! What Sepulkit's desktop app shows of extensions.
//!
//! The code of an extension runs in the host. All that comes from there is data, and all that goes
//! back is what the user has done. So nothing in here ever waits for an extension.
//!
//! Without the feature `view`, there's only what comes from the host, for programs that draw it in
//! another way.

pub mod door;
pub mod names;
pub mod reader;

#[cfg(feature = "view")]
pub mod area;
#[cfg(feature = "view")]
mod ask;
#[cfg(feature = "view")]
pub mod commands;
#[cfg(feature = "view")]
mod extensions;
#[cfg(all(test, feature = "view"))]
mod fake;
#[cfg(feature = "view")]
mod field;
#[cfg(feature = "view")]
mod given;
#[cfg(feature = "view")]
mod held;
#[cfg(feature = "view")]
pub mod keys;
#[cfg(feature = "view")]
mod look;
#[cfg(feature = "view")]
pub mod manage;
#[cfg(feature = "view")]
mod menu;
#[cfg(feature = "view")]
mod outgoing;
#[cfg(feature = "view")]
mod panel;
#[cfg(feature = "view")]
mod pressed;
#[cfg(feature = "view")]
pub mod still;

#[cfg(feature = "view")]
pub use area::Area;
#[cfg(feature = "view")]
pub use extensions::{Extensions, News};
#[cfg(feature = "view")]
pub use held::Held;
pub use names::PanelName;
