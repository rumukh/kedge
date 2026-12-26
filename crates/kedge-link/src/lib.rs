//! How Kedge programs on one machine find each other and talk.
//!
//! - [`place`]: the folder of a host, and the name of its pipe.
//! - [`pipe`]: the local connection, which only the current user can open.
//! - [`extension`]: what Kedge adds to the Agent Host Protocol.
//! - [`client`]: what every client needs. It starts a host, reconnects and never loses a prompt.
//! - [`files`]: names of files.
//! - [`mirror`]: the client's copy of what the host shows.
//!
//! Host and clients speak AHP 1.1. On the pipe, every message is one line of JSON.

pub mod client;
pub mod extension;
pub mod files;
pub mod mirror;
pub mod pipe;
pub mod place;
