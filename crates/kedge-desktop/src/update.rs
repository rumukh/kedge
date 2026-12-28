//! Looks for a later release of Kedge, and changes to it. `kedge` does all the work, as in a
//! terminal, so this only starts it and reads what it says.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use kedge_link::place::Place;
use kedge_supervisor::platform::hide_window;
use serde::Deserialize;

/// The latest release.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Latest {
    #[serde(rename = "latest")]
    pub number: String,
    /// What's new in it, in the words of whoever has made it.
    pub about: Option<String>,
    /// Whether it's later than the version on this computer.
    pub is_new: bool,
}

/// `kedge` in the same version as this app.
#[derive(Clone, Debug)]
pub struct Updater {
    pub kedge: PathBuf,
    pub place: Place,
}

impl Updater {
    /// The error is for the user, as below.
    pub async fn look(&self) -> Result<Latest, String> {
        let answer = self.run(&["update", "--check", "--json"]).await?;
        serde_json::from_slice(&answer).map_err(|error| error.to_string())
    }

    /// Gets the latest release and lets it take over. Returns when that's on its way.
    pub async fn change(&self) -> Result<(), String> {
        let done = self.run(&["update", "--no-wait", "--json"]).await;
        done.map(drop)
    }

    async fn run(&self, arguments: &[&str]) -> Result<Vec<u8>, String> {
        let mut command = std::process::Command::new(&self.kedge);
        command.args(arguments).stdin(Stdio::null());
        command.env("KEDGE_FOLDER", &self.place.folder);
        command.env("KEDGE_PIPE", &self.place.pipe);
        hide_window(&mut command);
        let output = tokio::process::Command::from(command).output().await;
        let output = output.map_err(|error| {
            let program = Path::display(&self.kedge);
            format!("{program} doesn't start: {error}.")
        })?;
        match output.status.success() {
            true => Ok(output.stdout),
            false => Err(problem_in(&String::from_utf8_lossy(&output.stderr))),
        }
    }
}

/// The last thing that `kedge` says is why it has failed. Before that, it says what it does.
fn problem_in(notes: &str) -> String {
    let last = notes.lines().rfind(|line| !line.trim().is_empty());
    let last = last.map(|line| line.strip_prefix("kedge: ").unwrap_or(line));
    last.unwrap_or("Nobody knows why it has failed.").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_kedge_is_understood() {
        let answer = r#"{ "current": "0.1.0", "latest": "0.2.0", "about": null, "isNew": true }"#;
        let latest = Latest {
            number: "0.2.0".into(),
            about: None,
            is_new: true,
        };
        assert_eq!(serde_json::from_str::<Latest>(answer).unwrap(), latest);
        let notes = "Downloading Kedge 0.2.0 (50 MB).\nkedge: The disk is full.\n";
        assert_eq!(problem_in(notes), "The disk is full.");
    }
}
