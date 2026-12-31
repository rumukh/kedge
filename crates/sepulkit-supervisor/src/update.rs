//! Looks for a later release of Sepulkit, and gets it. `sepulkit update` does all the work, as in a
//! terminal, so this only starts it and reads what it says.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use sepulkit_link::{
    AGENT_MARK, SESSION_MARK, UPDATE_MARK,
    place::Place,
    versions::{Asked, LatestRelease},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

use crate::platform::hide_window;

/// Finds releases for the Sepulkit in this place.
#[derive(Clone, Debug)]
pub struct Updater {
    /// `sepulkit` in the same version as the program that needs this.
    pub sepulkit: PathBuf,
    pub place: Place,
}

/// How the release should come in.
#[derive(Clone, Debug, Default)]
pub struct How {
    pub anyway: bool,
    pub at_once: bool,
    /// If it's for another device. Then nothing goes on if the result isn't needed any more.
    pub asked: Option<Asked>,
}

/// What `sepulkit update` says at the end.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Got {
    pub version: String,
    state: String,
}

impl Got {
    /// Whether the version still has to take over. Otherwise, it works already.
    pub fn is_coming(&self) -> bool {
        self.state == "requested"
    }
}

impl Updater {
    /// The error is for the user, as below.
    pub async fn look(&self) -> Result<LatestRelease, String> {
        self.run(&["--check"], None).await
    }

    /// Gets the latest release and lets it take over. Returns when that's on its way.
    pub async fn change(&self, how: &How) -> Result<Got, String> {
        let anyway = how.anyway.then_some("--anyway");
        let now = how.at_once.then_some("--now");
        let arguments = [Some("--no-wait"), anyway, now];
        let arguments: Vec<&str> = arguments.into_iter().flatten().collect();
        self.run(&arguments, how.asked.as_ref()).await
    }

    async fn run<T: DeserializeOwned>(
        &self,
        arguments: &[&str],
        asked: Option<&Asked>,
    ) -> Result<T, String> {
        let mut command = std::process::Command::new(&self.sepulkit);
        command.arg("update").args(arguments).arg("--json");
        command.env("SEPULKIT_FOLDER", &self.place.folder);
        command.env("SEPULKIT_PIPE", &self.place.pipe);
        // The user wants this, also if an agent has started the program that they use.
        for mark in [AGENT_MARK, SESSION_MARK, UPDATE_MARK] {
            command.env_remove(mark);
        }
        command.envs(asked.map(|asked| (UPDATE_MARK, json!(asked).to_string())));
        command.stdin(Stdio::null());
        hide_window(&mut command);
        let mut command = tokio::process::Command::from(command);
        let output = command.kill_on_drop(asked.is_some()).output().await;
        let output = output.map_err(|error| {
            let program = Path::display(&self.sepulkit);
            format!("{program} doesn't start: {error}.")
        })?;
        match output.status.success() {
            true => serde_json::from_slice(&output.stdout).map_err(|error| error.to_string()),
            false => Err(problem_in(&String::from_utf8_lossy(&output.stderr))),
        }
    }
}

/// The last thing that `sepulkit` says is why it has failed. Before that, it says what it does.
pub fn problem_in(notes: &str) -> String {
    let last = notes.lines().rfind(|line| !line.trim().is_empty());
    let last = last.map(|line| line.strip_prefix("sepulkit: ").unwrap_or(line));
    last.unwrap_or("Nobody knows why it has failed.").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_sepulkit_is_understood() {
        let answer = r#"{ "current": "0.1.0", "latest": "0.2.0", "about": null, "isNew": true }"#;
        let latest = LatestRelease {
            current: Some("0.1.0".into()),
            number: "0.2.0".into(),
            about: None,
            is_new: true,
        };
        assert_eq!(
            serde_json::from_str::<LatestRelease>(answer).unwrap(),
            latest
        );
        let is_coming = |state: &str| {
            let got = json!({ "version": "0.2.0", "state": state });
            serde_json::from_value::<Got>(got).unwrap().is_coming()
        };
        assert!(is_coming("requested") && !is_coming("works"));
        let notes = "Downloading Sepulkit 0.2.0 (50 MB).\nsepulkit: The disk is full.\n";
        assert_eq!(problem_in(notes), "The disk is full.");
    }
}
