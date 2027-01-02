//! Commands that no agent has called: the ones with which an automation looks whether there's
//! something to do. They run in the same shell and are checked in the same way, but nobody watches
//! them, and what counts is only what they print.

use std::{path::PathBuf, sync::Arc, thread, time::Duration};

use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{Command, Interpreter, LANGUAGE, OwnPrograms, Shell, Trouble, Went, meaning, output};
use crate::{
    Automations, Hidden, KnownAutomations,
    access::FireOnDrop,
    process::{End, Limit, Stop, Watch},
};

/// In bytes. Whoever only looks for news doesn't need more.
const LARGEST: usize = 64 * 1024;

/// So much of the output says why a command didn't work.
const LARGEST_REASON: usize = 1_000;

/// Runs commands for the host itself.
#[derive(Clone)]
pub struct Commands {
    interpreter: Arc<Interpreter>,
    own_programs: OwnPrograms,
    automations: KnownAutomations,
    hidden: Hidden,
}

impl Commands {
    pub(crate) fn new(shell: &Shell) -> Self {
        Self {
            interpreter: shell.interpreter.clone(),
            own_programs: shell.own_programs.clone(),
            automations: shell.automations.clone(),
            hidden: shell.ongoing.hidden().clone(),
        }
    }

    /// From now on, whoever checks a command asks this about automations. Before that, each of those
    /// leads to a question. Only the first call counts.
    pub fn tell_check(&self, automations: Arc<dyn Automations>) {
        self.automations.set(automations);
    }

    /// Starts this program with the variables that commands have. So it's the same one that an agent would get.
    pub fn program(&self, name: &str) -> std::process::Command {
        let mut program = std::process::Command::new(name);
        program
            .env_clear()
            .envs(self.interpreter.variables().iter());
        program
    }

    /// Runs a command and returns all that it has printed, without colours, keys of the user and the like. The error
    /// says why that's worth nothing: it has ended with an error, it has printed far too much, or it
    /// hasn't come to an end.
    pub async fn run(
        &self,
        command: String,
        folder: PathBuf,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let failed = |problem: std::io::Error| format!("The command wasn't started: {problem}.");
        let stop = Arc::new(Stop::new().map_err(failed)?);
        let _guard = FireOnDrop(stop.clone());
        let (sender, mut result) = oneshot::channel();
        let (this, theirs) = (self.clone(), stop.clone());
        // As for the commands of agents, a thread of its own keeps the time limit in any case.
        thread::Builder::new()
            .name("look".into())
            .spawn(move || {
                let _ = sender.send(this.run_here(&command, folder, limit, &theirs));
            })
            .map_err(failed)?;
        let result = tokio::select! {
            result = &mut result => result,
            () = cancel.cancelled() => {
                stop.fire();
                result.await
            }
        };
        result.unwrap_or_else(|_| Err("Sepulkit failed while it ran the command.".into()))
    }

    fn run_here(
        &self,
        text: &str,
        folder: PathBuf,
        limit: Duration,
        stop: &Stop,
    ) -> Result<String, String> {
        let mut variables = std::collections::BTreeMap::new();
        self.own_programs.add_to_changes(&mut variables);
        let command = Command {
            text,
            folder: &folder,
            variables: &variables,
            #[cfg(windows)]
            knows_other: None,
        };
        let (mut bytes, mut is_too_long) = (Vec::new(), false);
        let mut take = |more: Option<&[u8]>| {
            let more = more.unwrap_or_default();
            if bytes.len() + more.len() > LARGEST {
                is_too_long = true;
                stop.fire();
            } else {
                bytes.extend_from_slice(more);
            }
        };
        let watch = Watch {
            limit: &Limit::new(Some(limit)),
            goes_on: None,
            stop,
            output: &mut take,
            effort: &|_, _| {},
            interests: None,
            talk: None,
            stays: None,
        };
        let ran = self.interpreter.run(&command, watch, &|| {});
        let printed = self.hidden.hide(&output::plain(&bytes)).into_owned();
        if is_too_long {
            let most = LARGEST / 1024;
            return Err(format!("It printed more than {most} KB."));
        }
        let ran = match ran {
            Ok(Went::Ended(ran)) => ran,
            // Only what an agent has started can go on somewhere else.
            Ok(Went::Paused(_)) => return Err("It was interrupted.".into()),
            Err(Trouble::Folder) => {
                let folder = folder.display();
                return Err(format!(
                    "There's no folder {folder}, or it can't be entered."
                ));
            }
            Err(trouble) => return Err(format!("{}.", trouble.says())),
        };
        let start = printed.len().saturating_sub(LARGEST_REASON);
        let reason = printed[printed.ceil_char_boundary(start)..].trim();
        match ran.end {
            End::Exited(0) => Ok(printed),
            End::Exited(1)
                if !ran.is_from_shell && meaning::of_one(text, LANGUAGE, &printed).is_some() =>
            {
                Ok(printed)
            }
            End::Exited(code) => {
                let problem = format!("It ended with exit code {code}. {reason}");
                Err(problem.trim_end().into())
            }
            End::TimedOut => {
                let limit = limit.as_secs();
                let problem = format!("It hadn't come to an end after {limit} seconds. {reason}");
                Err(problem.trim_end().into())
            }
            End::Stopped => Err("It was interrupted.".into()),
        }
    }
}
