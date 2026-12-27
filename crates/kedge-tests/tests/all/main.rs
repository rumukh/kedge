//! Tests of the whole of Kedge. Every test starts a real host, see `rig`.

mod beyond;
mod cli;
mod connections;
#[allow(dead_code)]
#[path = "../../../kedge-import/tests/import/copilot.rs"]
mod copilot;
mod extension_commands;
mod extensions;
mod imports;
mod kills;
#[path = "../../../kedge-extensions/tests/programs/mod.rs"]
mod programs;
mod raw;
mod real;
mod rig;
mod sessions;
mod speed;
mod terminal;
