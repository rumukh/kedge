//! What the code of an extension can only do through the host: files, programs, the network.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use reqwest::Client;
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::id::SessionId;
use sepulkit_extension_messages::{Answer, FolderAccess, Needs, SecretNeed, Want, command_line};
use sepulkit_tools::{Access, Program, Reach};
use serde_json::json;
use tokio::task::spawn_blocking;
use tokio_util::sync::CancellationToken;

use crate::{
    fetch::{self, Asker, Hidden, Request},
    secrets::Secrets,
};

const DEFAULT_FETCH: f64 = 30.0;
pub const DEFAULT_RUN: f64 = 60.0;
const LONGEST_RUN: f64 = 600.0;

/// In bytes. Nobody writes a longer command, and everything else that a program gets to read takes too long to
/// look at.
const LONGEST_INPUT: usize = 20_000;

pub struct Outside {
    pub access: Access,
    pub client: Client,
    pub secrets: Arc<Secrets>,
    /// Where extensions can have folders of their own.
    pub folders: PathBuf,
}

/// What an extension wants to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl Command {
    /// For people. If it has something strange in it, that's only the program.
    pub fn line(&self) -> String {
        let line = command_line::command_line(&self.env, &self.program, &self.args);
        line.unwrap_or_else(|| format!("{} …", self.program))
    }
}

/// How long something may take that an extension wants, in seconds.
pub fn limit(wanted: Option<f64>, usual: f64) -> Duration {
    let seconds = wanted.filter(|it| !it.is_nan()).unwrap_or(usual);
    Duration::from_secs_f64(seconds.clamp(0.0, LONGEST_RUN))
}

/// Who wants something, and what the user has agreed to.
#[derive(Clone, Debug)]
pub struct Asking {
    pub extension: Arc<str>,
    pub session: SessionId,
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
const UNCHECKED: &str = "Sepulkit couldn't check this.";
const UNTRUSTED: &str = "This folder isn't trusted. So only a tool can do this here, after the \
                         user has approved the call.";
const FAR: &str = "This session was imported, and its folder is on another computer. So files and \
                   programs can't be used before the user goes on with it.";

impl Asking {
    /// Fails if it can't have anything to do with programs here.
    pub fn may_run(&self) -> Result<(), String> {
        let why_not = match self {
            Self {
                only_asks: true, ..
            } => ONLY_ASKS,
            Self { is_far: true, .. } => FAR,
            Self {
                may_change: false, ..
            } => UNTRUSTED,
            _ => return Ok(()),
        };
        Err(why_not.into())
    }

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
            Want::Fetch { .. } | Want::WriteFile { .. } if asking.only_asks => {
                Err(ONLY_ASKS.into())
            }
            Want::ReadFile { .. } | Want::WriteFile { .. } | Want::FindFiles { .. }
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
                seconds,
            } => {
                let request = Request {
                    url,
                    method,
                    headers,
                    body,
                    limit: limit(seconds, DEFAULT_FETCH),
                };
                let asker = Asker {
                    extension: &asking.extension,
                    needs: &asking.needs,
                    secret: &|need| self.secret(&asking.extension, need),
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
                env,
                input,
                seconds,
            } => {
                let (command, input) = (Command { program, args, env }, input.unwrap_or_default());
                let folder = asking.folder.clone();
                let (program, hidden) = self.allow(&command, &input, folder, asking).await?;
                let limit = limit(seconds, DEFAULT_RUN);
                let ended = self.access.run(program, input, limit, cancel).await;
                let ended = ended.map_err(|problem| hidden.hide_in(problem))?;
                Ok(json!({
                    "exitCode": ended.exit_code,
                    "stdout": hidden.hide_in(ended.output),
                    "stderr": hidden.hide_in(ended.errors),
                }))
            }
            // Whoever runs the engine takes care of these.
            Want::Costs { .. }
            | Want::Progress { .. }
            | Want::Prompt { .. }
            | Want::Start { .. }
            | Want::Write { .. }
            | Want::Read { .. }
            | Want::Stop { .. } => Ok(json!(null)),
        }
    }

    /// What it takes to run something in this folder, if the user has agreed to it. What comes back from
    /// it must not have any secrets.
    pub async fn allow(
        &self,
        command: &Command,
        input: &str,
        folder: PathBuf,
        asking: &Asking,
    ) -> Result<(Program, Hidden), String> {
        let Command { program, args, env } = command;
        let need = command_line::allowing(&asking.needs.programs, env, program, args);
        let need = need.ok_or_else(|| format!("`needs.programs` doesn't have {program}."))?;
        asking.may_run()?;
        self.check(command, input, asking).await?;
        let mut variables: Vec<(String, String)> = env.clone().into_iter().collect();
        for secret in &asking.needs.secrets {
            if secret.program.as_ref() == Some(&need.name) {
                let value = self.secret(&asking.extension, secret)?;
                variables.push((secret.name.clone(), value));
            }
        }
        let hidden = Hidden::of(&Asker {
            extension: &asking.extension,
            needs: &asking.needs,
            secret: &|need| self.secret(&asking.extension, need),
        });
        let program = Program {
            name: program.clone(),
            arguments: args.clone(),
            variables,
            folder,
        };
        Ok((program, hidden))
    }

    /// Fails if the user would have to be asked about this and hasn't agreed to it, as with commands of an
    /// agent. Some programs take commands from what they read, so that counts, too.
    pub async fn check(
        &self,
        command: &Command,
        input: &str,
        asking: &Asking,
    ) -> Result<(), String> {
        if asking.is_confirmed {
            return Ok(());
        }
        let Command { program, args, env } = command.clone();
        let program = Program {
            name: program,
            arguments: args,
            variables: env.into_iter().collect(),
            folder: asking.folder.clone(),
        };
        let input = Some(input).filter(|input| input.len() <= LONGEST_INPUT);
        let input = input.unwrap_or_default().to_owned();
        let access = self.access.clone();
        // It looks at files.
        let why = spawn_blocking(move || access.why_ask(&program, &input));
        match why.await.unwrap_or_else(|_| Some(UNCHECKED.into())) {
            None => Ok(()),
            Some(why) => Err(format!(
                "{why} So the user has to be asked first. Give the tool, the command or the button a \
                 `confirm` that says what's about to happen."
            )),
        }
    }

    /// The one that this extension has for programs that shouldn't start in a project.
    pub fn own_folder(&self, extension: &str) -> PathBuf {
        self.folders.join(extension)
    }

    pub async fn make_own_folder(&self, extension: &str) -> Result<(), String> {
        let folder = self.own_folder(extension);
        let made = spawn_blocking(move || {
            fs::create_dir_all(&folder)
                .map_err(|error| format!("{} can't be created: {error}", folder.display()))
        });
        made.await.unwrap_or_else(|_| Err(UNCHECKED.into()))
    }

    /// Nobody needs it any more. Blocks for a moment, because what has just ended in there can still have it
    /// open.
    pub fn remove_folder(&self, extension: &str) {
        const PATIENCE: Duration = Duration::from_secs(5);
        let (folder, begun) = (self.own_folder(extension), Instant::now());
        while let Err(error) = fs::remove_dir_all(&folder)
            && error.kind() != io::ErrorKind::NotFound
        {
            if begun.elapsed() > PATIENCE {
                tracing::warn!(%error, extension, "the folder of an extension stays");
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn secret(&self, extension: &str, need: &SecretNeed) -> Result<String, String> {
        let name = &need.name;
        match self.secrets.get(extension, need) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(format!(
                "The user hasn't entered {name} yet. That's done with `sepulkit extension secret \
                 {extension} {name}`."
            )),
            Err(error) => Err(format!("{name} can't be read: {error}")),
        }
    }
}
