//! The `shell` tool.
//!
//! Every call is a new process. What carries over is the current folder and the environment
//! variables: a command reports them when it ends, and the next one starts with them.

use std::{
    collections::BTreeMap,
    env,
    fmt::Write,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use sepulkit_core::{
    id::SessionId,
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    AGENT_MARK, SESSION_MARK, arguments, call_check, failure,
    irreversible::{Found, Situation, Start, project, read_settings, why_ask},
    paths,
    process::{self, End, Finished, Stop, Variables},
    trust::{CurrentSettings, UNTRUSTED},
};

mod meaning;
mod output;
mod own_programs;
use output::Output;
pub use own_programs::OwnPrograms;

#[cfg_attr(windows, path = "shell/powershell.rs")]
#[cfg_attr(unix, path = "shell/bash.rs")]
mod interpreter;
use interpreter::{Interpreter, LANGUAGE};
#[cfg(test)]
mod tests;

/// Long enough for 99% of the commands that a developer's agent has run. A command that hangs is
/// rare, and one that's stopped just before it's done has wasted all its time.
const DEFAULT_LIMIT: Duration = Duration::from_secs(600);

/// How long the smallest command may take, on a computer that's busy with something else.
const LONGEST_TRY: Duration = Duration::from_secs(60);

/// How long to wait for the check of a command. Usually it takes a few milliseconds, but a drive may not
/// answer any more.
const LONGEST_CHECK: Duration = Duration::from_secs(10);

/// How long to wait for a command that was told to stop. Usually it takes a few milliseconds, and
/// processes that can't be stopped are given up much earlier.
const LONGEST_STOP: Duration = Duration::from_secs(20);

pub struct Shell {
    spec: ToolSpec,
    interpreter: Arc<Interpreter>,
    own_programs: OwnPrograms,
    own_settings: Arc<CurrentSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    command: String,
    timeout: Option<f64>,
}

/// What the next command has to know.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// `None` until a command leaves the session's folder.
    folder: Option<PathBuf>,
    /// Those that commands have changed, or removed if there's no value.
    variables: BTreeMap<String, Option<String>>,
}

struct Command<'a> {
    text: &'a str,
    folder: &'a Path,
    /// What to change compared with our own variables.
    variables: &'a BTreeMap<String, Option<String>>,
}

/// Why a command didn't run.
enum Trouble {
    /// Its folder can't be entered.
    Folder,
    Shell(io::Error),
}

impl From<io::Error> for Trouble {
    fn from(problem: io::Error) -> Self {
        Self::Shell(problem)
    }
}

struct Ran {
    end: End,
    /// Whether the exit code is about something that the shell itself couldn't do, such as finding a
    /// program. Bash isn't that exact.
    is_from_shell: bool,
    survivors: bool,
    /// What it has started in the background and didn't wait for. It was stopped with it.
    left_running: Vec<String>,
    /// `None` if the command didn't get to report them.
    changes: Option<Changes>,
}

struct Changes {
    folder: PathBuf,
    variables: BTreeMap<String, Option<String>>,
}

struct Snapshot {
    folder: PathBuf,
    variables: Variables,
}

/// Where the next command starts, by what the last one has left behind. `None` if none has ever left
/// the session's folder.
pub fn folder(state: &Value) -> Option<PathBuf> {
    State::deserialize(state).ok()?.folder
}

impl Shell {
    /// Uses PowerShell on Windows and bash everywhere else.
    pub fn new(
        own_programs: OwnPrograms,
        own_settings: Arc<CurrentSettings>,
    ) -> Result<Self, String> {
        let interpreter = Interpreter::find(variables(&own_programs))?;
        Ok(Self::with(interpreter, own_programs, own_settings))
    }

    fn with(
        interpreter: Interpreter,
        own_programs: OwnPrograms,
        own_settings: Arc<CurrentSettings>,
    ) -> Self {
        process::no_error_dialogs();
        let description = format!(
            "Runs a command in {} and returns its output, including errors, and its exit code. \
             The current folder and environment variables carry over to the next call, nothing \
             else does. When a call ends, everything it has started is stopped, so start a server \
             in the same call that uses it. Nobody can answer prompts. The middle of long output \
             is left out, and all of it is in a file.",
            interpreter.description
        );
        Self {
            spec: ToolSpec {
                name: "shell".into(),
                description,
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "timeout": {
                            "type": "integer",
                            "description": format!(
                                "Seconds until the command is stopped. {} if left out.",
                                DEFAULT_LIMIT.as_secs()
                            ),
                        },
                    },
                    "required": ["command"],
                    "additionalProperties": false,
                }),
            },
            interpreter: Arc::new(interpreter),
            own_programs,
            own_settings,
        }
    }

    pub fn name(&self) -> &'static str {
        self.interpreter.description
    }

    /// Makes the next command start faster. Call this when one is likely to come soon.
    pub fn warm_up(&self) {
        self.interpreter.warm_up();
    }

    /// See [`crate::Tools::try_out`].
    pub fn try_out(&self) -> Result<(), String> {
        let problem = |problem: String| format!("Commands don't work: {problem}");
        let stop = Stop::new().map_err(|error| problem(error.to_string()))?;
        // Only one word. PowerShell would write each one on a line of its own.
        let command = Command {
            text: "echo works",
            folder: &env::temp_dir(),
            variables: &BTreeMap::new(),
        };
        let mut output = Vec::new();
        let ran = self.interpreter.run(&command, LONGEST_TRY, &stop, |bytes| {
            output.extend_from_slice(bytes.unwrap_or_default());
        });
        let output = String::from_utf8_lossy(&output);
        match ran {
            Ok(ran) if ran.end == End::Exited(0) && output.trim() == "works" => Ok(()),
            Ok(ran) => Err(problem(format!("{:?}. {}", ran.end, output.trim()))),
            Err(Trouble::Folder) => Err(problem("there's no folder for them.".into())),
            Err(Trouble::Shell(error)) => Err(problem(format!("{error}."))),
        }
    }
}

/// Those that commands start with.
pub fn variables(own_programs: &OwnPrograms) -> Variables {
    let mut variables = Variables::own();
    own_programs.add_to(&mut variables);
    // Git would wait for a password that nobody can type.
    if variables.get("GIT_TERMINAL_PROMPT").is_none() {
        variables.set("GIT_TERMINAL_PROMPT", "0");
    }
    variables
}

#[async_trait]
impl Tool for Shell {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let call = Call::new(arguments, place)?;
        // PowerShell takes a `\r` alone for the end of a line, too.
        let lines = call.command.split(['\r', '\n']).map(str::trim);
        let mut lines = lines.filter(|line| !line.is_empty());
        let mut title = format!("Run {}", lines.next().unwrap_or_default());
        if lines.next().is_some() {
            title.push_str(" ...");
        }
        let why_ask = if place.trusted {
            let interpreter = Arc::clone(&self.interpreter);
            let own_settings = Arc::clone(&self.own_settings);
            let place = place.clone();
            in_time(LONGEST_CHECK, move || {
                look_at(&call, &place, &interpreter, &own_settings)
            })?
        } else {
            Some(UNTRUSTED.into())
        };
        Ok(call_check(&title, false, why_ask.as_deref()))
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        let call = match Call::new(&arguments, &context.place) {
            Ok(call) => call,
            Err(problem) => return failure(problem),
        };
        let stop = match Stop::new() {
            Ok(stop) => Arc::new(stop),
            Err(problem) => return failure(format!("The command wasn't started: {problem}")),
        };
        // If nobody waits for the result any more, the command has to end as well.
        let _guard = FireOnDrop(Arc::clone(&stop));
        let (sender, mut result) = oneshot::channel();
        let started = {
            let interpreter = Arc::clone(&self.interpreter);
            let own_programs = self.own_programs.clone();
            let stop = Arc::clone(&stop);
            let file = output::file(&context.scratch, context.execution);
            let show = Arc::clone(&context.live_output);
            // A thread of its own can wait for the process, its output and its time limit all at
            // once, and it keeps the time limit even if everything else is busy.
            thread::Builder::new().name("shell".into()).spawn(move || {
                let output = Output::new(file, &*show);
                let _ = sender.send(call.run(&interpreter, &own_programs, &stop, output));
            })
        };
        if let Err(problem) = started {
            return failure(format!("The command wasn't started: {problem}"));
        }
        let result = tokio::select! {
            result = &mut result => result,
            () = context.cancel.cancelled() => {
                stop.fire();
                // Only a folder on a drive that doesn't answer any more takes this long.
                match tokio::time::timeout(LONGEST_STOP, result).await {
                    Ok(result) => result,
                    Err(_) => return failure(
                        "The command was interrupted, but its folder doesn't answer any more.",
                    ),
                }
            }
        };
        result.unwrap_or_else(|_| failure("Sepulkit failed while it ran the command."))
    }
}

/// Why the user has to approve a command in a folder that they trust.
fn look_at(
    call: &Call,
    place: &Workplace,
    interpreter: &Interpreter,
    own_settings: &CurrentSettings,
) -> Option<String> {
    let mut variables = interpreter.variables().clone();
    let start = Start::of(&|name| variables.get(name)?.to_str().map(Into::into));
    variables.change(&call.state.variables);
    let scratch = paths::scratch(&place.scratch);
    let session = paths::real(&place.folder).unwrap_or_else(|_| place.folder.clone());
    let project = project(&session, place.trusted_folder.as_deref(), &start);
    why_ask(
        &call.command,
        &Situation {
            language: LANGUAGE,
            project: &project,
            session: &session,
            scratch: scratch.as_deref(),
            folder: call.folder(),
            variable: &|name| variables.get(name)?.to_str().map(Into::into),
            start: &start,
            own_settings: &own_settings.get(),
            look: &|path| Found::from(&session, path),
            read: &|path| read_settings(&session, path),
        },
    )
}

/// If the check itself fails or takes too long, it's better to ask than to run something that nobody has
/// looked at.
fn in_time(
    limit: Duration,
    check: impl FnOnce() -> Option<String> + Send + 'static,
) -> Result<Option<String>, String> {
    let (sender, answer) = mpsc::channel();
    // After a panic, there's nobody left who could send an answer.
    let check = move || drop(sender.send(check()));
    let started = thread::Builder::new().name("check".into()).spawn(check);
    started.map_err(|problem| format!("Sepulkit couldn't check the command: {problem}"))?;
    Ok(match answer.recv_timeout(limit) {
        Ok(why_ask) => why_ask,
        Err(RecvTimeoutError::Disconnected) => Some("Sepulkit couldn't check this.".into()),
        Err(RecvTimeoutError::Timeout) => Some("Sepulkit couldn't check this in time.".into()),
    })
}

struct FireOnDrop(Arc<Stop>);

impl Drop for FireOnDrop {
    fn drop(&mut self) {
        self.0.fire();
    }
}

struct Call {
    command: String,
    limit: Duration,
    session: SessionId,
    session_folder: PathBuf,
    state: State,
}

impl Call {
    fn new(arguments_: &Value, place: &Workplace) -> Result<Self, String> {
        let Arguments { command, timeout } = arguments(arguments_)?;
        if command.contains('\0') {
            return Err("The command contains a NUL character.".into());
        }
        let limit = match timeout {
            None => DEFAULT_LIMIT,
            Some(seconds) if seconds > 0.0 => {
                Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
            }
            Some(_) => return Err("`timeout` must be more than 0.".into()),
        };
        // If the state is from a version that did this differently, starting over is fine.
        let state = place.state.clone().map(serde_json::from_value);
        Ok(Self {
            command,
            // A day, so that nothing overflows.
            limit: limit.min(Duration::from_secs(24 * 60 * 60)),
            session: place.session,
            session_folder: place.folder.clone(),
            state: state.and_then(Result::ok).unwrap_or_default(),
        })
    }

    /// Where the command starts: in the folder that the last one has left behind.
    fn folder(&self) -> &Path {
        self.state.folder.as_ref().unwrap_or(&self.session_folder)
    }

    fn run(
        self,
        interpreter: &Interpreter,
        own_programs: &OwnPrograms,
        stop: &Stop,
        mut output: Output,
    ) -> ToolOutcome {
        let mut notes = String::new();
        let folder = self.folder();
        let mut variables = self.state.variables.clone();
        own_programs.add_to_changes(&mut variables);
        // Whatever another command has made of them.
        variables.insert(AGENT_MARK.into(), Some("1".into()));
        variables.insert(SESSION_MARK.into(), Some(self.session.to_string()));
        let begun = Instant::now();
        let ran = interpreter.run(
            &Command {
                text: &self.command,
                folder,
                variables: &variables,
            },
            self.limit,
            stop,
            |bytes| match bytes {
                Some(bytes) => output.push(bytes),
                None => output.show(),
            },
        );
        let seconds = begun.elapsed().as_secs_f64();
        let collected = output.finish();
        let ran = match ran {
            Ok(ran) => ran,
            // It was checked for this folder, so it can't just run in another one.
            Err(Trouble::Folder) => {
                let problem = format!(
                    "The command didn't run, because its folder doesn't exist or can't be entered: \
                     {}",
                    folder.display()
                );
                if folder == self.session_folder {
                    return failure(problem);
                }
                let state = State {
                    folder: None,
                    ..self.state.clone()
                };
                return ToolOutcome {
                    state: Some(json!(state)),
                    ..failure(format!(
                        "{problem}\nThe next command starts in {}",
                        self.session_folder.display()
                    ))
                };
            }
            Err(Trouble::Shell(problem)) => {
                return failure(format!(
                    "{}The shell failed: {problem}",
                    with_line_end(collected.text)
                ));
            }
        };

        let mut state = self.state.clone();
        let changed = ran.changes.is_some_and(|mut changes| {
            own_programs.remove_from_changes(&mut changes.variables);
            let moved = changes.folder != folder;
            if moved {
                let _ = writeln!(notes, "Folder: {}", changes.folder.display());
            }
            if changes.folder.to_str().is_none() {
                notes.push_str(
                    "The next command won't start there, because the name isn't UTF-8.\n",
                );
                state.folder = None;
            } else if moved || state.folder.is_some() {
                state.folder = Some(changes.folder);
            }
            if cfg!(windows) {
                // `Foo` and `FOO` are the same variable there.
                let changed = &changes.variables;
                let is_kept = |name: &String, _: &mut Option<String>| {
                    !changed.keys().any(|other| other.eq_ignore_ascii_case(name))
                };
                state.variables.retain(is_kept);
            }
            state.variables.extend(changes.variables);
            state != self.state
        });
        let meaning = match ran.end {
            End::Exited(1) if !ran.is_from_shell => {
                meaning::of_one(&self.command, LANGUAGE, &collected.text)
            }
            _ => None,
        };
        let _ = match ran.end {
            End::Exited(code) if code < -0xffff => {
                write!(notes, "Exit code: {code} (0x{:08X})", code.cast_unsigned())
            }
            End::Exited(code) => match meaning {
                Some(meaning) => write!(notes, "Exit code: {code} ({meaning})"),
                None => write!(notes, "Exit code: {code}"),
            },
            End::TimedOut => {
                let limit = self.limit.as_secs_f64();
                write!(
                    notes,
                    "The command was stopped after its limit of {limit} s."
                )
            }
            End::Stopped => write!(notes, "The command was interrupted."),
        };
        notes += &match ran.end {
            _ if ran.survivors => {
                "\nSomething that the command had started didn't stop when it was told to.".into()
            }
            End::Exited(_) => stopped_with_it(&ran.left_running),
            End::TimedOut | End::Stopped => " Everything it had started was stopped, too.".into(),
        };
        ToolOutcome {
            parts: vec![Part::Text(with_line_end(collected.text) + &notes)],
            is_error: ran.end != End::Exited(0) && meaning.is_none(),
            details: json!({
                "ended": match ran.end {
                    End::Exited(_) => "exited",
                    End::TimedOut => "timed_out",
                    End::Stopped => "stopped",
                },
                "exit_code": match ran.end {
                    End::Exited(code) => Some(code),
                    _ => None,
                },
                // Only there if it isn't 0 and still no failure, such as `nothing found`.
                "exit_code_means": meaning,
                "seconds": seconds,
                "folder": state.folder.as_ref().unwrap_or(&self.session_folder).to_string_lossy(),
                "full_output": collected.file.as_ref().map(|file| file.to_string_lossy()),
            }),
            state: changed.then(|| json!(state)),
        }
    }
}

impl Ran {
    fn unchanged(finished: Finished) -> Self {
        Self {
            end: finished.end,
            is_from_shell: false,
            survivors: finished.survivors,
            #[cfg(windows)]
            left_running: finished.left_running,
            #[cfg(unix)]
            left_running: Vec::new(),
            changes: None,
        }
    }
}

/// Without this, an agent believes that its build goes on in the background, and promises to say when
/// it's done.
fn stopped_with_it(left_running: &[String]) -> String {
    const MOST: usize = 5;
    const LONGEST: usize = 100;
    if left_running.is_empty() {
        return String::new();
    }
    let mut names = Vec::new();
    for name in left_running.iter().take(MOST) {
        let line = name.lines().next().unwrap_or_default();
        let end = line.floor_char_boundary(LONGEST);
        let more = if end < name.len() { "…" } else { "" };
        names.push(format!("`{}{more}`", &line[..end]));
    }
    if left_running.len() > MOST {
        names.push("…".into());
    }
    format!(
        "\nStopped, because this command has ended: {}. If something has to finish, wait for it in \
         the same command.",
        names.join(", ")
    )
}

fn changes(before: &Variables, after: Snapshot) -> Changes {
    let mut variables = BTreeMap::new();
    for (name, value) in after.variables.iter() {
        if before.get(name) != Some(value)
            && let (Some(name), Some(value)) = (name.to_str(), value.to_str())
        {
            variables.insert(name.to_owned(), Some(value.to_owned()));
        }
    }
    for (name, _) in before.iter() {
        if after.variables.get(name).is_none()
            && let Some(name) = name.to_str()
        {
            variables.insert(name.to_owned(), None);
        }
    }
    Changes {
        folder: after.folder,
        variables,
    }
}

fn with_line_end(mut text: String) -> String {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text
}
