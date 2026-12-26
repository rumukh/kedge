//! What an agent can do: run commands, read and change files, and use what extensions add.

use kedge_core::{message::Part, tool::ToolOutcome};
use serde::Deserialize;
use serde_json::Value;

mod paths;
mod process;
mod shell;
#[cfg(test)]
mod testing;

pub use shell::Shell;

fn arguments<'a, T: Deserialize<'a>>(value: &'a Value) -> Result<T, String> {
    T::deserialize(value).map_err(|problem| format!("Invalid arguments: {problem}."))
}

fn failure(problem: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(problem.into())],
        is_error: true,
        ..ToolOutcome::default()
    }
}
