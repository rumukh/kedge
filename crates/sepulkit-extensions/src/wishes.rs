//! What the code of an extension can only do through the host: files, programs, the network.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use reqwest::Client;
use sepulkit_contain::be_silent_if_ending;
use sepulkit_extension_messages::{Answer, FolderAccess, Needs, Want};
use sepulkit_tools::{Access, Program, Reach};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    fetch::{self, Asker, Request},
    secrets::Secrets,
};

const DEFAULT_RUN: f64 = 60.0;
const LONGEST_RUN: f64 = 600.0;

pub struct Outside {
    pub access: Access,
    pub client: Client,
    pub secrets: Arc<Secrets>,
}

/// Who wants something, and what the user has agreed to.
#[derive(Clone, Debug)]
pub struct Asking {
    pub extension: Arc<str>,
    pub needs: Arc<Needs>,
    /// The one of the session.
    pub folder: PathBuf,
    /// See [`Place`](crate::Place).
    pub is_far: bool,
    /// This only finds out what the user is asked. Before they have answered, nothing may happen.
    pub only_asks: bool,
    /// Whether it may change files and run programs: the folder is trusted, or the user has approved
    /// this call.
    pub may_change: bool,
    /// The user was asked, so it may also do what can't be undone.
    pub is_confirmed: bool,
}

const ONLY_ASKS: &str = "`confirm` only says what the user is asked, and they haven't agreed yet. So \
                         it can't use servers and programs or change files. `run` can do that.";
const UNTRUSTED: &str = "This folder isn't trusted. So only a tool can do this here, after the \
                         user has approved the call.";
const FAR: &str = "This session was imported, and its folder is on another computer. So files and \
                   programs can't be used before the user goes on with it.";

impl Asking {
    fn reach(&self) -> Reach {
        let mut reach = Reach {
            folder: self.folder.clone(),
            ..Reach::default()
        };
        for need in &self.needs.folders {
            let path = match need.path.as_str() {
                "." => self.folder.clone(),
                path => match path.strip_prefix('~') {
                    Some(rest) => {
                        let inside = Path::new(rest.trim_start_matches('/'));
                        // Anything else could lead out of it.
                        let is_name = |part| matches!(part, Component::Normal(_));
                        match (std::env::home_dir(), inside.components().all(is_name)) {
                            (Some(home), true) => home.join(inside),
                            _ => continue,
                        }
                    }
                    None => path.into(),
                },
            };
            match need.access {
                FolderAccess::Read => reach.read.push(path),
                FolderAccess::Write => reach.write.push(path),
            }
        }
        reach
    }
}

impl Outside {
    /// Does something for an extension. If it's cancelled, this returns once everything has stopped.
    pub async fn fulfil(&self, want: Want, asking: &Asking, cancel: &CancellationToken) -> Answer {
        match self.try_to(want, asking, cancel).await {
            Ok(done) => Answer::Done(done),
            Err(problem) => {
                be_silent_if_ending();
                Answer::Failed(problem)
            }
        }
    }

    async fn try_to(
        &self,
        want: Want,
        asking: &Asking,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, String> {
        const STOPPED: &str = "This was stopped.";
        match want {
            Want::Fetch { .. } | Want::WriteFile { .. } | Want::Run { .. } if asking.only_asks => {
                Err(ONLY_ASKS.into())
            }
            Want::ReadFile { .. }
            | Want::WriteFile { .. }
            | Want::FindFiles { .. }
            | Want::Run { .. }
                if asking.is_far =>
            {
                Err(FAR.into())
            }
            Want::Sleep { ms } => tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(ms)) => Ok(json!(null)),
                () = cancel.cancelled() => Err(STOPPED.into()),
            },
            Want::Fetch {
                url,
                method,
                headers,
                body,
            } => {
                let request = Request {
                    url,
                    method,
                    headers,
                    body,
                };
                let asker = Asker {
                    extension: &asking.extension,
                    needs: &asking.needs,
                    secret: &|name, server| self.secret(&asking.extension, name, server),
                };
                tokio::select! {
                    answer = fetch::fetch(&self.client, request, &asker) => answer,
                    () = cancel.cancelled() => Err(STOPPED.into()),
                }
            }
            Want::ReadFile { path } => {
                let read = self.access.read_file(path, asking.reach(), cancel);
                read.await.map(Into::into)
            }
            Want::WriteFile { path, text } => {
                if !asking.may_change {
                    return Err(UNTRUSTED.into());
                }
                let write = self.access.write_file(path, text, asking.reach(), cancel);
                write.await.map(Into::into)
            }
            Want::FindFiles { pattern } => {
                let find = self.access.find_files(pattern, asking.reach(), cancel);
                find.await.map(Into::into)
            }
            Want::Run {
                program,
                args,
                input,
                seconds,
            } => {
                self.run(program, args, input, seconds, asking, cancel)
                    .await
            }
            // Whoever runs the engine takes care of these.
            Want::Costs { .. } | Want::Progress { .. } | Want::Prompt { .. } => Ok(json!(null)),
        }
    }

    async fn run(
        &self,
        name: String,
        arguments: Vec<String>,
        input: Option<String>,
        seconds: Option<f64>,
        asking: &Asking,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, String> {
        if !asking.needs.programs.iter().any(|need| need.name == name) {
            return Err(format!("`needs.programs` doesn't have {name}."));
        }
        if !asking.may_change {
            return Err(UNTRUSTED.into());
        }
        if !asking.is_confirmed {
            let (access, folder) = (self.access.clone(), asking.folder.clone());
            let command = (name.clone(), arguments.clone(), input.clone());
            // It looks at files.
            let why = tokio::task::spawn_blocking(move || {
                let input = command.2.as_deref().unwrap_or_default();
                access.why_ask(&command.0, &command.1, input, &folder)
            });
            let why = why.await;
            let why = why.unwrap_or_else(|_| Some("Sepulkit couldn't check this.".into()));
            if let Some(why) = why {
                return Err(format!(
                    "{why} That can't be undone, so the user has to be asked first. Give the tool, \
                     the command or the button a `confirm` that says what's about to happen."
                ));
            }
        }
        let seconds = seconds.unwrap_or(DEFAULT_RUN).clamp(0.0, LONGEST_RUN);
        let program = Program {
            name,
            arguments,
            input: input.unwrap_or_default(),
            folder: asking.folder.clone(),
            limit: Duration::from_secs_f64(if seconds.is_nan() {
                DEFAULT_RUN
            } else {
                seconds
            }),
        };
        let ended = self.access.run(program, cancel).await?;
        Ok(json!({
            "exitCode": ended.exit_code,
            "stdout": ended.output,
            "stderr": ended.errors,
        }))
    }

    fn secret(&self, extension: &str, name: &str, server: &str) -> Result<String, String> {
        match self.secrets.get(extension, name, server) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(format!(
                "The user hasn't entered {name} yet. That's done with `sepulkit extension secret \
                 {extension} {name}`."
            )),
            Err(error) => Err(format!("{name} can't be read: {error}")),
        }
    }
}
