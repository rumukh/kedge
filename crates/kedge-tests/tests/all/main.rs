//! Tests of the whole of Kedge. Every test starts a real host, see `rig`.

mod beyond;
mod cli;
mod connections;
#[allow(dead_code)]
#[path = "../../../kedge-import/tests/import/copilot.rs"]
mod copilot;
mod imports;
mod kills;
#[cfg(target_os = "linux")]
mod network;
mod pair;
mod raw;
mod real;
mod remote;
mod rig;
#[cfg(unix)]
mod service;
mod sessions;
mod speed;
mod terminal;
