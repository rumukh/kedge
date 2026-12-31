//! Hosts on other devices.
//!
//! - [`key`]: who a device is.
//! - [`code`] and [`pairing`]: how two devices get to know each other, and [`invitation`]: how a phone
//!   does that with its camera.
//! - [`tls`]: the connection between two that do.
//! - [`known`]: the devices that can be controlled from here, and [`address`]: where they are.
//! - [`reach`]: finds the way to one of them.
//! - [`letters`]: bytes that people can read out and type.

pub mod address;
pub mod code;
pub mod invitation;
pub mod key;
pub mod known;
pub mod letters;
pub mod pairing;
pub mod reach;
pub mod tls;
