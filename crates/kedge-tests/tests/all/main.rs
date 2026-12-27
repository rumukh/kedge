//! Tests of the whole of Kedge. Every test starts a real host, see `rig`.

mod beyond;
mod cli;
mod connections;
#[allow(dead_code)]
#[path = "../../../kedge-import/tests/import/copilot.rs"]
mod copilot;
mod imports;
mod kills;
mod raw;
mod real;
mod rig;
mod sessions;
mod speed;
mod terminal;
