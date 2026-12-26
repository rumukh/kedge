//! What an agent can do: run commands, read and change files, and use what extensions add.

use std::{path::PathBuf, sync::Arc};

use kedge_core::{
    message::Part,
    tool::{Tool, ToolOutcome},
};
use serde::Deserialize;
use serde_json::Value;

mod diff;
mod edit;
mod ext;
mod files;
mod image;
mod irreversible;
mod paths;
mod process;
mod read;
mod shell;
#[cfg(test)]
mod testing;
mod text;
mod trust;

use edit::{Edit, Write};
use ext::Ext;
use read::Read;
use shell::Shell;
use trust::OwnSettings;

/// All the tools of an agent. One set is enough for all sessions.
pub struct Tools {
    shell: Arc<Shell>,
    all: Arc<[Arc<dyn Tool>]>,
}

impl Tools {
    /// `own_settings` are the files and folders in which Kedge keeps what it's allowed to do. An
    /// agent may only change them with approval, even in a trusted folder.
    ///
    /// Fails if there's no shell.
    pub fn new(own_settings: Vec<PathBuf>) -> Result<Self, String> {
        let own_settings = OwnSettings::new(own_settings);
        let shell = Arc::new(Shell::new(own_settings.clone())?);
        let all: [Arc<dyn Tool>; 5] = [
            shell.clone(),
            Arc::new(Read::new()),
            Arc::new(Edit::new(own_settings.clone())),
            Arc::new(Write::new(own_settings)),
            Arc::new(Ext::new()),
        ];
        Ok(Self {
            shell,
            all: all.into(),
        })
    }

    /// Always the same ones in the same order.
    pub fn all(&self) -> &Arc<[Arc<dyn Tool>]> {
        &self.all
    }

    /// Makes the next command start faster. Call this when one is likely to come soon, for example
    /// when a prompt arrives. It returns at once.
    pub fn warm_up(&self) {
        self.shell.warm_up();
    }
}

fn arguments<'a, T: Deserialize<'a>>(value: &'a Value) -> Result<T, String> {
    T::deserialize(value).map_err(|problem| format!("Invalid arguments: {problem}."))
}

/// A number of things, from 1. Some models write whole numbers as `10.0`.
#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "f64")]
struct Count(usize);

impl TryFrom<f64> for Count {
    type Error = &'static str;

    fn try_from(number: f64) -> Result<Self, Self::Error> {
        if number.fract() != 0.0 {
            return Err("it must be a whole number");
        }
        if number < 1.0 {
            return Err("it must be 1 or more");
        }
        Ok(Self(number as usize))
    }
}

/// Runs work with files where it doesn't get into anyone's way.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let result = tokio::task::spawn_blocking(work).await;
    result.unwrap_or_else(|_| Err("Kedge failed while it did this.".into()))
}

fn failure(problem: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(problem.into())],
        is_error: true,
        ..ToolOutcome::default()
    }
}
