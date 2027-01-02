//! The `shell` tool.
//!
//! Every call is a new process. What carries over is the current folder and the environment
//! variables: a command reports them when it ends, and the next one starts with them.
//!
//! A call can also return before its command has ended, see [`ongoing`]. Then nothing carries over.

use std::{
    cell::Cell,
    collections::BTreeMap,
    env, fs,
    io::{self, ErrorKind},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use sepulkit_core::{
    blob::Blobs,
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::Part,
    tool::{
        Background, CallCheck, FindInstructions, Tool, ToolContext, ToolOutcome, ToolSpec,
        Workplace,
    },
};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::{
    AGENT_MARK, AutomationCall, CALL_MARK, Hidden, IMAGES_MARK, KnownAutomations, SERVER_MARK,
    SESSION_MARK, WORK_MARK, WorkCall, ZONE_MARK, arguments,
    automations::STARTS_AGENTS,
    call_check,
    checks::{self, About, Run, Seen},
    failure,
    irreversible::{
        Found, Situation, Start, in_time, project, read_settings, takes, why_ask, within,
    },
    keeping::{Keeping, Kept, News, Taking},
    paths,
    process::{self, End, Finished, Left, Limit, Paused, Programs, Stop, Variables, Watch},
    trust::{CurrentSettings, UNTRUSTED},
};

mod commands;
mod folders;
#[cfg(windows)]
#[cfg_attr(not(test), expect(dead_code))]
mod locked;
pub mod meaning;
mod ongoing;
mod output;
mod own_programs;
mod places;
pub use commands::Commands;
pub use ongoing::{Held, Look, Offered, Ongoing, keep_limits_up_to};
use ongoing::{SHORT_LIMIT, Watched};
use output::{Collected, Output};
pub use own_programs::OwnPrograms;

#[cfg_attr(windows, path = "shell/powershell.rs")]
#[cfg_attr(unix, path = "shell/bash.rs")]
mod interpreter;
use interpreter::Interpreter;
pub use interpreter::LANGUAGE;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub use tests::shells_for;

/// Long enough for 99% of the commands that a developer's agent has run. A command that hangs is
/// rare, and one that's stopped just before it's done has wasted all its time.
const DEFAULT_LIMIT: Duration = Duration::from_secs(600);

/// How long the smallest command may take, on a computer that's busy with something else.
const LONGEST_TRY: Duration = Duration::from_secs(60);

/// How long to wait for a command that was told to stop. Usually it takes a few milliseconds, and
/// processes that can't be stopped are given up much earlier.
const LONGEST_STOP: Duration = Duration::from_secs(20);

/// The same for what has to happen before a command can run. Usually that's a few milliseconds as well, and
/// a second or two for thousands of files.
const LONGEST_KEEPING: Duration = Duration::from_secs(60);

pub struct Shell {
    spec: ToolSpec,
    earlier: [ToolSpec; 1],
    interpreter: Arc<Interpreter>,
    own_programs: OwnPrograms,
    own_settings: Arc<CurrentSettings>,
    /// Those that go on without their calls.
    ongoing: Ongoing,
    automations: KnownAutomations,
    keeping: Arc<Keeping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    command: String,
    timeout: Option<f64>,
    #[serde(default, deserialize_with = "background")]
    background: Option<Background>,
}

fn background<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Background>, D::Error> {
    match &Value::deserialize(from)? {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::String(kind) if kind.is_empty() => Ok(None),
        Value::String(kind) if kind == "server" => Ok(Some(Background::Server)),
        // Its end isn't lost, so that's what it is if somebody doesn't say it.
        Value::Bool(true) => Ok(Some(Background::Task)),
        Value::String(kind) if kind == "task" => Ok(Some(Background::Task)),
        other => {
            let problem = format!("`background` has to be \"task\" or \"server\", not {other}");
            Err(de::Error::custom(problem))
        }
    }
}

/// What the next command has to know.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// `None` until a command leaves the session's folder.
    folder: Option<PathBuf>,
    /// Those that commands have changed, or removed if there's no value.
    variables: BTreeMap<String, Option<String>>,
    /// Whether the agent has heard that its commands run in the other PowerShell, and not yet that this is over.
    knows_other: bool,
    /// The last folder, if no command can start there any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    lost: Option<Lost>,
}

/// A folder in which no command can start any more, for example because it was deleted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Lost {
    folder: String,
    /// The [request](Workplace::request) of the command that has found this out. The model has written all others of
    /// the same reply for this folder, so they don't run either. Somewhere else, an `rm -r build` would delete
    /// something else.
    request: RequestId,
}

impl State {
    /// The state is saved, so no key of the user should be in there. Returns what the agent has to know about that.
    fn forget_keys(&mut self, output: &Output) -> String {
        let has_key = |value: &Option<String>| value.as_ref().is_some_and(|it| output.hides(it));
        let gone = self.variables.extract_if(.., |_, value| has_key(value));
        let gone: Vec<_> = gone.map(|(name, _)| format!("`{name}`")).collect();
        match &gone[..] {
            [] => String::new(),
            [name] => {
                format!("{name} has a key of the user, so the next command doesn't get it.\n")
            }
            names => format!(
                "These have keys of the user, so the next command doesn't get them: {}\n",
                names.join(", ")
            ),
        }
    }
}

struct Command<'a> {
    text: &'a str,
    folder: &'a Path,
    /// What to change compared with our own variables.
    variables: &'a BTreeMap<String, Option<String>>,
    /// Whether its agent knows that commands run in the other PowerShell. It changes when the agent hears
    /// something else, see [`Interpreter::run`]. `None` if the command is right for both.
    #[cfg(windows)]
    knows_other: Option<&'a Cell<bool>>,
}

/// Why a command didn't run.
enum Trouble {
    /// Its folder can't be entered.
    Folder,
    Shell(io::Error),
    /// It would have run in another PowerShell than its agent expects. This tells the agent.
    #[cfg(windows)]
    Changed(&'static str),
}

impl Trouble {
    fn says(&self) -> String {
        match self {
            Self::Folder => format!("{NO_FOLDER}."),
            Self::Shell(problem) => format!("The shell failed: {problem}"),
            #[cfg(windows)]
            Self::Changed(news) => (*news).into(),
        }
    }
}

impl From<io::Error> for Trouble {
    fn from(problem: io::Error) -> Self {
        Self::Shell(problem)
    }
}

/// What has become of a command.
enum Went {
    Ended(Ran),
    /// It goes on, but nobody looks after it any more. That only happens to those whose calls have
    /// returned.
    Paused(Paused),
}

struct Ran {
    end: End,
    /// Whether the exit code is about something that the shell itself couldn't do, such as finding a
    /// program. Bash isn't that exact.
    is_from_shell: bool,
    survivors: bool,
    /// What it has started in the background and didn't wait for. It was stopped with it.
    left_running: Vec<String>,
    /// The servers of build tools that have stayed.
    left: Option<Left>,
    /// What its agent should know about the shell, because the command looks like a question about that.
    about_shell: Option<&'static str>,
    /// `None` if the command didn't get to report them.
    changes: Option<Changes>,
    /// See [`Finished::programs`].
    programs: Option<Programs>,
    /// The exit codes of its last pipe, if the shell was asked for them.
    pipe: Vec<i32>,
    /// Where the shell was at the end, if that's known.
    folder: Option<PathBuf>,
}

/// What there is to say about a command that's over.
struct Over {
    ran: Result<Ran, Trouble>,
    output: Collected,
    took: Duration,
    /// About what it has thrown away.
    news: News,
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

/// Where the next command has its temporary files, by the same.
pub fn temporary(state: Option<&Value>) -> PathBuf {
    let name = if cfg!(windows) { "TEMP" } else { "TMPDIR" };
    let mut changed = Variables::default();
    if let Some(state) = state.and_then(|state| State::deserialize(state).ok()) {
        changed.change(&state.variables);
    }
    let folder = changed.get(name).map(ToOwned::to_owned);
    folder
        .or_else(|| env::var_os(name))
        .map_or_else(env::temp_dir, PathBuf::from)
}

impl Shell {
    /// Uses PowerShell on Windows and bash everywhere else.
    pub fn new(
        own_programs: OwnPrograms,
        own_settings: Arc<CurrentSettings>,
        keeping: Arc<Keeping>,
        hidden: Hidden,
    ) -> Result<Self, String> {
        let interpreter = Interpreter::find(variables(&own_programs))?;
        Ok(Self {
            ongoing: Ongoing::new(hidden),
            ..Self::with(interpreter, own_programs, own_settings, keeping)
        })
    }

    fn with(
        interpreter: Interpreter,
        own_programs: OwnPrograms,
        own_settings: Arc<CurrentSettings>,
        keeping: Arc<Keeping>,
    ) -> Self {
        process::no_error_dialogs();
        let description = format!(
            "Runs a command in {} and returns its output, including errors, and its exit code. \
             The current folder and environment variables carry over to the next call, nothing \
             else does. When a command ends, everything it has started is stopped. Nobody can \
             answer prompts. The middle of long output is left out, and all of it is in a file.",
            interpreter.description
        );
        let spec = ToolSpec {
            name: "shell".into(),
            description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": {
                        "type": "integer",
                        "description": format!(
                            "Seconds until the command is stopped. One that's still at work by then goes \
                             on in the background instead, if this is at least {}. {} if left out, and \
                             no limit with `background`. It doesn't count for a `server`.",
                            SHORT_LIMIT.as_secs(),
                            DEFAULT_LIMIT.as_secs()
                        ),
                    },
                    "background": {
                        "type": "string",
                        "enum": ["task", "server"],
                        "description": "The call returns after 5 seconds, and the command goes \
                            on. `task` is for something that ends, such as a build, while you \
                            do something else: you go on when it has ended, even if your turn \
                            is over by then. `server` is for something that should stay. In \
                            all other cases, leave this out: waiting for a command costs \
                            nothing.",
                    },
                },
                "required": ["command"],
                "additionalProperties": false,
            }),
        };
        // Until 0.9. If a command goes on at its limit now, its result says so.
        let mut before_it_could_go_on = spec.clone();
        before_it_could_go_on.parameters["properties"]["timeout"]["description"] =
            "Seconds until the command is stopped. 600 if left out, and no limit with `background`. \
             It doesn't count for a `server`."
                .into();
        Self {
            spec,
            earlier: [before_it_could_go_on],
            interpreter: Arc::new(interpreter),
            own_programs,
            own_settings,
            ongoing: Ongoing::default(),
            automations: KnownAutomations::default(),
            keeping,
        }
    }

    pub fn ongoing(&self) -> &Ongoing {
        &self.ongoing
    }

    pub fn name(&self) -> &'static str {
        self.interpreter.description
    }

    pub fn automations(&self) -> &KnownAutomations {
        &self.automations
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
            #[cfg(windows)]
            knows_other: None,
        };
        let mut output = Vec::new();
        let watch = Watch {
            limit: &Limit::new(Some(LONGEST_TRY)),
            goes_on: None,
            stop: &stop,
            output: &mut |bytes| output.extend_from_slice(bytes.unwrap_or_default()),
            effort: &|_, _| {},
            interests: None,
            talk: None,
            stays: None,
        };
        let ran = self.interpreter.run(&command, watch, &|| {});
        let output = String::from_utf8_lossy(&output);
        match ran {
            Ok(Went::Ended(ran)) if ran.end == End::Exited(0) && output.trim() == "works" => Ok(()),
            Ok(Went::Ended(ran)) => Err(problem(format!("{:?}. {}", ran.end, output.trim()))),
            Ok(Went::Paused(_)) => Err(problem("nobody has waited for the first one.".into())),
            Err(Trouble::Folder) => Err(problem("there's no folder for them.".into())),
            Err(Trouble::Shell(error)) => Err(problem(format!("{error}."))),
            #[cfg(windows)]
            Err(Trouble::Changed(news)) => Err(problem(news.into())),
        }
    }

    /// From now on, it's as if Windows were stuck.
    #[cfg(all(test, windows))]
    pub async fn get_stuck(&self) {
        // One that's just being created would still work.
        while !self.interpreter.has_all_spares() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.interpreter.act_stuck(true);
        self.interpreter.kill_spares();
    }
}

/// Those that commands start with.
pub fn variables(own_programs: &OwnPrograms) -> Variables {
    let mut variables = Variables::own();
    own_programs.add_to(&mut variables);
    for (name, value) in [
        // Git would wait for a password that nobody can type.
        ("GIT_TERMINAL_PROMPT", "0"),
        // Some programs look at this. They print less then, and no colours.
        ("AI_AGENT", "sepulkit"),
    ] {
        if variables.get(name).is_none() {
            variables.set(name, value);
        }
    }
    variables
}

#[async_trait]
impl Tool for Shell {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn earlier(&self) -> &[ToolSpec] {
        &self.earlier
    }

    fn check(&self, arguments: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let call = Call::new(arguments, place)?;
        // PowerShell takes a `\r` alone for the end of a line, too.
        let lines = call.command.split(['\r', '\n']).map(str::trim);
        let mut lines = lines.filter(|line| !line.is_empty());
        let doing = if call.background.is_some() {
            "Start"
        } else {
            "Run"
        };
        let mut title = format!("{doing} {}", lines.next().unwrap_or_default());
        if lines.next().is_some() {
            title.push_str(" ...");
        }
        let words = ["sepulkit", "automation"];
        let starts_agents = words.iter().any(|word| call.command.contains(word));
        let (check, place) = (Check::new(self), place.clone());
        let why_ask = match place.trusted {
            true => in_time(move || check.trusted(&call, &place))?,
            // Whoever allows this has to know what goes on after it, or where nothing asks them.
            false if starts_agents => {
                let more = in_time(move || check.untrusted(&call, &place))?;
                let more = more.map(|more| format!("\n{more}"));
                Some(format!("{UNTRUSTED}{}", more.unwrap_or_default()))
            }
            false => Some(UNTRUSTED.into()),
        };
        Ok(call_check(&title, false, why_ask.as_deref()))
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        let call = match Call::new(&arguments, &context.place) {
            Ok(call) => call,
            Err(problem) => return failure(problem),
        };
        let wanted = call.background;
        if wanted.is_some()
            && let Some(problem) = self.ongoing.are_too_many(call.session)
        {
            return failure(problem);
        }
        let file = output::file(&context.scratch, context.execution);
        let command = Watched::new(
            context.execution,
            call.session,
            call.command.clone(),
            call.limit,
            Output::new(
                file,
                Arc::clone(&context.live_output),
                self.ongoing.hidden(),
            ),
            self.own_programs.folders(),
            self.ongoing.folder_of(context.execution),
        );
        let command = match command {
            Ok(mut command) => {
                command.is_server = wanted == Some(Background::Server);
                Arc::new(command.in_place(call.folder()))
            }
            Err(problem) => return failure(format!("The command wasn't started: {problem}")),
        };
        self.ongoing.add(Arc::clone(&command));
        // If nobody waits for the result any more, the command has to end as well.
        let _guard = StopOnDrop(&self.ongoing, Arc::clone(&command));
        let folder = call.folder().to_owned();
        let has_own_limit = call.has_own_limit;
        let (sender, mut result) = oneshot::channel();
        let call = Arc::new(call);
        let started = {
            let interpreter = Arc::clone(&self.interpreter);
            let own_programs = self.own_programs.clone();
            let command = Arc::clone(&command);
            let instructions = Arc::clone(&context.instructions);
            let blobs = Arc::clone(&context.blobs);
            let check = Check::new(self);
            let place = context.place.clone();
            // A thread of its own can wait for the process, its output and its time limit all at
            // once, and it keeps the time limit even if everything else is busy.
            thread::Builder::new().name("shell".into()).spawn(move || {
                let run = || {
                    let keeping = Arc::clone(&check.keeping);
                    let kept = check.keep(&call, place, command.call);
                    let settle = || match kept {
                        Some(kept) => keeping.settle(kept),
                        None => Some(News::of_nothing()),
                    };
                    call.run(
                        &interpreter,
                        &own_programs,
                        &command,
                        &*instructions,
                        &*blobs,
                        settle,
                    )
                };
                let ended = panic::catch_unwind(AssertUnwindSafe(run));
                let ended = ended.unwrap_or_else(|_| Some((command.is_over(), failure(CRASHED))));
                if ended.is_some() {
                    command.remove_folder();
                }
                match ended {
                    Some((true, outcome)) => command.has_ended(outcome),
                    Some((false, outcome)) => drop(sender.send(outcome)),
                    // Somebody else looks after it by now.
                    None => {}
                }
            })
        };
        if let Err(problem) = started {
            return failure(format!("The command wasn't started: {problem}"));
        }
        let result = tokio::select! {
            biased;
            result = &mut result => result,
            () = context.cancel.cancelled() => {
                command.stop.fire();
                // Only a folder on a drive that doesn't answer any more takes this long.
                match tokio::time::timeout(LONGEST_STOP, result).await {
                    Ok(result) => result,
                    Err(_) => return failure(
                        "The command was interrupted, but its folder doesn't answer any more.",
                    ),
                }
            }
            kind = command.time_to_let_go(
                wanted,
                self.ongoing.first_look(),
                &context.detach,
            ) => match command.let_go() {
                Some(so_far) => {
                    if !has_own_limit {
                        command.limit.lift();
                    }
                    return self.goes_on(&command, so_far, kind, &folder);
                }
                None => result.await,
            },
        };
        result.unwrap_or_else(|_| failure(CRASHED))
    }
}

const CRASHED: &str = "Sepulkit failed while it ran the command.";

impl Shell {
    /// What a call returns while its command goes on.
    fn goes_on(
        &self,
        command: &Watched,
        so_far: Collected,
        kind: Background,
        folder: &Path,
    ) -> ToolOutcome {
        let call = command.call;
        let id = self.ongoing.name_of(call).unwrap_or(call.to_string());
        let about = match kind {
            Background::Task => format!(
                "You're told when it has ended, even if your turn is over by then. If there's nothing \
                 else to do, wait for it: sepulkit running --wait {id}"
            ),
            Background::Server => "It stays until somebody stops it.".into(),
        };
        let place = command.output().place();
        let (so_it_goes, to_stop) = command.how_it_goes_on();
        // The description of the tool promises that they do, and that's right for all other commands.
        let text = format!(
            "{}{so_it_goes} Its folder and variables don't carry over. {about}\n\
             {to_stop}: sepulkit running --stop {id}\n{place}",
            with_line_end(so_far.text)
        );
        ToolOutcome {
            parts: vec![Part::Text(text)],
            details: json!({
                "ended": "goes_on",
                "command": command.text(),
                "folder": folder.to_string_lossy(),
                "full_output": so_far.file.as_ref().map(|file| file.to_string_lossy()),
            }),
            background: Some(kind),
            ..ToolOutcome::default()
        }
    }
}

/// Finds out why the user has to approve a command.
struct Check {
    interpreter: Arc<Interpreter>,
    own_settings: Arc<CurrentSettings>,
    automations: KnownAutomations,
    keeping: Arc<Keeping>,
    #[cfg(windows)]
    ongoing: Ongoing,
}

/// Where a command would run.
struct At<'a> {
    session: SessionId,
    /// What the agent may change as it likes.
    project: &'a Path,
    session_folder: &'a Path,
    scratch: Option<&'a Path>,
    folder: &'a Path,
    variables: &'a Variables,
    start: &'a Start,
    /// See [`State::knows_other`]. Then that's the one it runs in, or it doesn't run.
    knows_other: bool,
    /// Whether it's fine to look at the files there.
    may_look: bool,
}

fn start(variables: &Variables) -> Start {
    Start::of(&|name| variables.get(name)?.to_str().map(Into::into))
}

impl Check {
    fn new(shell: &Shell) -> Self {
        Self {
            interpreter: Arc::clone(&shell.interpreter),
            own_settings: Arc::clone(&shell.own_settings),
            automations: shell.automations.clone(),
            keeping: Arc::clone(&shell.keeping),
            #[cfg(windows)]
            ongoing: shell.ongoing.clone(),
        }
    }

    /// In a folder that the user trusts.
    fn trusted(&self, call: &Call, place: &Workplace) -> Option<String> {
        self.in_place(call, place, |at| self.why_ask(&call.command, at))
    }

    /// Saves what a command takes away, right before it runs. `None` if nobody could find out what that is.
    fn keep(self, call: &Arc<Call>, place: Workplace, id: ExecutionId) -> Option<Kept> {
        let call = Arc::clone(call);
        let keep = move || {
            let look =
                |at: &At| self.with_situation(&call.command, at, |it| takes(&call.command, it));
            let mut taken = self.in_place(&call, &place, look);
            #[cfg(windows)]
            self.ongoing.free(taken.cleared.iter().map(|it| &**it));
            if call.background == Some(Background::Server) {
                // It mostly serves the file that it gets, and somebody else works on that meanwhile.
                taken.losses.retain(|loss| !loss.is_guess);
            }
            // It doesn't get what earlier commands have changed. With another `PATH`, that could be any
            // program, and nobody would look after it.
            let git = || {
                let mut git = std::process::Command::new("git");
                git.env_clear().envs(self.interpreter.variables().iter());
                git
            };
            self.keeping.keep(Taking {
                session: call.session,
                call: id,
                command: &call.command,
                folder: call.folder(),
                taken,
                git: &git,
            })
        };
        within(LONGEST_KEEPING, keep).ok()?.ok()
    }

    fn in_place<T>(&self, call: &Call, place: &Workplace, action: impl FnOnce(&At) -> T) -> T {
        let mut variables = self.interpreter.variables().clone();
        let start = start(&variables);
        variables.change(&call.state.variables);
        let scratch = paths::scratch(&place.scratch);
        let session = paths::real(&place.folder).unwrap_or_else(|_| place.folder.clone());
        action(&At {
            session: place.session,
            project: &project(&session, place.trusted_folder.as_deref(), &start),
            session_folder: &session,
            scratch: scratch.as_deref(),
            folder: call.folder(),
            variables: &variables,
            start: &start,
            knows_other: call.state.knows_other,
            may_look: true,
        })
    }

    /// The user has to approve it in any case, so this is only about what else they should know. Nobody
    /// looks at the folder for that.
    fn untrusted(&self, call: &Call, place: &Workplace) -> Option<String> {
        let mut variables = self.interpreter.variables().clone();
        let start = start(&variables);
        variables.change(&call.state.variables);
        let at = At {
            session: place.session,
            project: &place.folder,
            session_folder: &place.folder,
            scratch: None,
            folder: call.folder(),
            variables: &variables,
            start: &start,
            knows_other: call.state.knows_other,
            may_look: false,
        };
        self.why_ask(&call.command, &at)
    }

    fn why_ask(&self, command: &str, at: &At) -> Option<String> {
        self.with_situation(command, at, |it| why_ask(command, it))
    }

    fn with_situation<T>(&self, command: &str, at: &At, action: impl FnOnce(&Situation) -> T) -> T {
        let session = at.session_folder;
        action(&Situation {
            language: LANGUAGE,
            project: at.project,
            session,
            scratch: at.scratch,
            folder: at.folder,
            variable: &|name| at.variables.get(name)?.to_str().map(Into::into),
            start: at.start,
            own_settings: &self.own_settings.get(),
            look: &|path| match at.may_look {
                true => Found::from(session, path),
                false => Found::nothing(path),
            },
            read: &|path| at.may_look.then(|| read_settings(session, path))?,
            automation: &|folder, is_remote, arguments, before| {
                let call = AutomationCall {
                    session: Some(at.session),
                    session_folder: session,
                    folder,
                    is_remote,
                    arguments,
                    before,
                };
                let look = |command: &str, folder: &Path| self.why_ask_look(command, folder, at);
                let asks = self.automations.why_ask(&call, look);
                asks.or_else(|| self.why_unclear(command, arguments, at))
            },
            work: &|is_remote, arguments, input| {
                self.automations.why_ask_for_work(&WorkCall {
                    session: Some(at.session),
                    is_remote,
                    arguments,
                    input,
                })
            },
        })
    }

    /// The same for a command that looks first. The host will run it, so it doesn't have the variables of
    /// the agent.
    fn why_ask_look(&self, command: &str, folder: &Path, at: &At) -> Option<String> {
        let variables = self.interpreter.variables();
        let real = paths::real(folder).unwrap_or_else(|_| folder.into());
        let at = At {
            session: at.session,
            project: match real == at.session_folder {
                true => at.project,
                false => &real,
            },
            session_folder: &real,
            scratch: None,
            folder,
            variables,
            start: &start(variables),
            knows_other: false,
            may_look: true,
        };
        self.with_situation(command, &at, |it| {
            let work = |_: bool, _: &[String], _: &[String]| Some(STARTS_AGENTS.to_owned());
            why_ask(command, &Situation { work: &work, ..*it })
        })
    }

    /// Why `sepulkit automation` may do something else than what was checked.
    fn why_unclear(&self, command: &str, arguments: &[String], at: &At) -> Option<String> {
        // For another session, the command that looks first would run in another folder.
        let named = command.to_uppercase();
        let mut marks = [SESSION_MARK, ZONE_MARK].into_iter();
        if let Some(mark) = marks.find(|mark| named.contains(mark)) {
            return Some(format!(
                "This is about automations and about `{mark}`, so Sepulkit can't tell in which session \
                 or when they'd start an agent."
            ));
        }
        let is_changed = |argument: &String| argument.is_empty() || argument.contains('"');
        let can_change = at.knows_other || self.interpreter.changes_arguments(command);
        if can_change && arguments.iter().any(is_changed) {
            let reason = "This is about automations, and this PowerShell leaves out empty arguments and \
                          splits others at quotation marks. So Sepulkit can't tell what it does.";
            return Some(reason.into());
        }
        None
    }
}

struct StopOnDrop<'a>(&'a Ongoing, Arc<Watched>);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        let Self(ongoing, command) = self;
        // If it goes on without its call, it can do so.
        if !command.was_let_go() {
            command.stop.fire();
            ongoing.forget(command.call);
        }
    }
}

struct Call {
    command: String,
    /// `None` if it may go on for as long as it wants.
    limit: Option<Duration>,
    /// Whether the agent has set that limit.
    has_own_limit: bool,
    background: Option<Background>,
    session: SessionId,
    request: RequestId,
    session_folder: PathBuf,
    time_zone: Option<String>,
    work: Option<PromptId>,
    state: State,
}

impl Call {
    fn new(arguments_: &Value, place: &Workplace) -> Result<Self, String> {
        let Arguments {
            command,
            timeout,
            background,
        } = arguments(arguments_)?;
        if command.contains('\0') {
            return Err("The command contains a NUL character.".into());
        }
        // Agents also set one for a server, out of habit. That would be its end sooner or later.
        let limit = match timeout.filter(|_| background != Some(Background::Server)) {
            None => background.is_none().then_some(DEFAULT_LIMIT),
            Some(seconds) if seconds > 0.0 => {
                Some(Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX))
            }
            Some(_) => return Err("`timeout` must be more than 0.".into()),
        };
        // If the state is from a version that did this differently, starting over is fine.
        let state = place.state.clone().map(serde_json::from_value::<State>);
        let state = state.and_then(Result::ok).unwrap_or_default();
        let lost = state.lost.as_ref();
        if let Some(Lost { folder, .. }) = lost.filter(|lost| lost.request == place.request) {
            let next = next_folder(&place.folder);
            return Err(format!("{NO_FOLDER}: {folder}\n{next}"));
        }
        Ok(Self {
            command,
            limit,
            has_own_limit: timeout.is_some(),
            background,
            session: place.session,
            request: place.request,
            session_folder: place.folder.clone(),
            time_zone: place.time_zone.clone(),
            work: place.work,
            state,
        })
    }

    /// Where the command starts: in the folder that the last one has left behind.
    fn folder(&self) -> &Path {
        self.state.folder.as_ref().unwrap_or(&self.session_folder)
    }

    /// Runs it until it has ended. Returns whether its call has returned before that. Then the outcome is
    /// only about the rest. `None` if somebody else looks after it by now. `settle` is called at the end.
    fn run(
        &self,
        interpreter: &Interpreter,
        own_programs: &OwnPrograms,
        command: &Watched,
        instructions: &FindInstructions,
        blobs: &dyn Blobs,
        settle: impl FnOnce() -> Option<News>,
    ) -> Option<(bool, ToolOutcome)> {
        let mut variables = self.state.variables.clone();
        own_programs.add_to_changes(&mut variables);
        // Whatever another command has made of them.
        variables.insert(AGENT_MARK.into(), Some("1".into()));
        variables.insert(SESSION_MARK.into(), Some(self.session.to_string()));
        variables.insert(ZONE_MARK.into(), self.time_zone.clone());
        variables.insert(WORK_MARK.into(), self.work.map(|work| work.to_string()));
        variables.insert(CALL_MARK.into(), Some(command.call.to_string()));
        let is_server = self.background == Some(Background::Server);
        let text = |path: PathBuf| path.into_os_string().into_string().ok();
        let own_folder = command.folder();
        let for_server = own_folder.filter(|_| is_server).map(Path::to_owned);
        variables.insert(SERVER_MARK.into(), for_server.and_then(text));
        let for_images = own_folder.map(folders::list_of_images);
        variables.insert(IMAGES_MARK.into(), for_images.and_then(text));
        let knows_other = Cell::new(self.state.knows_other);
        let shell_command = Command {
            text: &self.command,
            folder: self.folder(),
            variables: &variables,
            #[cfg(windows)]
            knows_other: Some(&knows_other),
        };
        let run = |watch: Watch| interpreter.run(&shell_command, watch, &|| command.begins());
        let ran = match command.watch(run) {
            Ok(Went::Paused(paused)) => return Some((true, look_after(command, paused, settle)?)),
            Ok(Went::Ended(ran)) => Ok(ran),
            Err(trouble) => Err(trouble),
        };
        let took = command.age();
        let was_let_go = command.is_over();
        let over = Over {
            ran,
            output: command.output().finish(),
            took,
            news: settle().unwrap_or_default(),
        };
        let outcome = match was_let_go {
            true => end_of(command, over),
            false => {
                let state = State {
                    knows_other: knows_other.get(),
                    lost: None,
                    ..self.state.clone()
                };
                let mut outcome = self.outcome(own_programs, command, over, state);
                let now = match &outcome.state {
                    Some(state) => folder(state),
                    None => self.state.folder.clone(),
                };
                let now = now.unwrap_or_else(|| self.session_folder.clone());
                let mut places = places::named(&self.command, &[self.folder(), &now]);
                places.push(now);
                outcome.instructions = instructions(&places);
                let images = command
                    .folder()
                    .map(|folder| folders::images(folder, blobs));
                outcome.parts.extend(images.unwrap_or_default());
                outcome
            }
        };
        Some((was_let_go, outcome))
    }

    fn outcome(
        &self,
        own_programs: &OwnPrograms,
        command: &Watched,
        over: Over,
        mut state: State,
    ) -> ToolOutcome {
        let Over {
            ran,
            output: collected,
            took,
            news,
        } = over;
        let folder = self.folder();
        let mut notes = with_line_end(news.text);
        let mut ran = match ran {
            Ok(ran) => ran,
            // It was checked for this folder, so it can't just run in another one.
            Err(Trouble::Folder) => {
                let problem = format!("{NO_FOLDER}: {}", folder.display());
                if folder == self.session_folder {
                    return failure(problem);
                }
                self.lose(folder, &mut state);
                let next = next_folder(&self.session_folder);
                return ToolOutcome {
                    state: Some(json!(state)),
                    ..failure(format!("{problem}\n{next}"))
                };
            }
            Err(trouble) => {
                let text = with_line_end(collected.text);
                return ToolOutcome {
                    state: (state != self.state).then(|| json!(state)),
                    ..failure(format!("{text}{notes}{}", trouble.says()))
                };
            }
        };

        let changes = ran.changes.take();
        let last = changes.as_ref().map_or(folder, |it| &it.folder);
        notes += &self.ends_in(last, &mut state);
        if let Some(mut changes) = changes {
            own_programs.remove_from_changes(&mut changes.variables);
            if cfg!(windows) {
                // `Foo` and `FOO` are the same variable there.
                let changed = &changes.variables;
                let is_kept = |name: &String, _: &mut Option<String>| {
                    !changed.keys().any(|other| other.eq_ignore_ascii_case(name))
                };
                state.variables.retain(is_kept);
            }
            state.variables.extend(changes.variables);
        }
        notes += &state.forget_keys(&command.output());
        notes += ran.about_shell.unwrap_or_default();
        let meaning = ran.meaning(&self.command, &collected.text);
        let inside = ran.inside(meaning, took, &collected, command);
        notes += &ran.how_it_ended(meaning, inside.but, command);
        let mut details = ran.details(meaning, took, &collected, &inside.checks);
        let folder = state.folder.as_ref().unwrap_or(&self.session_folder);
        details["folder"] = json!(folder.to_string_lossy());
        add_to(&mut details, news.details);
        ToolOutcome {
            parts: vec![Part::Text(with_line_end(collected.text) + &notes)],
            is_error: ran.is_error(meaning),
            details,
            state: (state != self.state).then(|| json!(state)),
            ..ToolOutcome::default()
        }
    }

    /// The next command starts where this one has ended, if it can. Returns what the agent has to know about that.
    fn ends_in(&self, folder: &Path, state: &mut State) -> String {
        let name = folder.display();
        let problem = match folder.to_str() {
            _ if is_gone(folder) => format!("The folder is gone: {name}"),
            None => {
                format!("Folder: {name}\nNo command can start there, because the name isn't UTF-8.")
            }
            Some(_) => {
                let moved = folder != self.folder();
                if moved || state.folder.is_some() {
                    state.folder = Some(folder.into());
                }
                return match moved {
                    true => format!("Folder: {name}\n"),
                    false => String::new(),
                };
            }
        };
        self.lose(folder, state);
        format!("{problem}\n{}\n", next_folder(&self.session_folder))
    }

    /// Commands start in the session's folder again.
    fn lose(&self, folder: &Path, state: &mut State) {
        state.folder = None;
        // If it's that one, all others are written for it as well.
        state.lost = (folder != self.session_folder).then(|| Lost {
            folder: folder.to_string_lossy().into(),
            request: self.request,
        });
    }
}

/// Where commands start that the model writes after it has heard that they've lost their folder.
fn next_folder(session_folder: &Path) -> String {
    let next = match is_gone(session_folder) {
        true => "No command can run until the session's folder is there again:",
        false => "From now on, commands start in",
    };
    format!("{next} {}", session_folder.display())
}

/// Whether there's certainly no folder there any more. If a drive just doesn't answer, nobody knows that.
fn is_gone(folder: &Path) -> bool {
    match fs::metadata(folder) {
        Ok(what) => !what.is_dir(),
        Err(problem) => matches!(
            problem.kind(),
            ErrorKind::NotFound | ErrorKind::NotADirectory
        ),
    }
}

/// Goes on looking after a command whose call has returned, until it has ended. Returns what the agent has
/// to know about that, or `None` if somebody else looks after it by now.
fn look_after(
    command: &Watched,
    mut paused: Paused,
    settle: impl FnOnce() -> Option<News>,
) -> Option<ToolOutcome> {
    let ran = loop {
        // Whoever has wanted it may have given up.
        paused = command.hand_out(paused)?;
        let go_on = |watch: Watch| interpreter::go_on(paused, command.text(), watch);
        match command.watch(go_on) {
            Ok(Went::Paused(again)) => paused = again,
            Ok(Went::Ended(ran)) => break Ok(ran),
            Err(trouble) => break Err(trouble),
        }
    };
    let over = Over {
        ran,
        output: command.output().finish(),
        took: command.age(),
        news: settle().unwrap_or_default(),
    };
    Some(end_of(command, over))
}

/// The same on a thread of its own. What another host has saved for it is up to [`Keeping::clean`].
fn go_on(command: Arc<Watched>, paused: Paused) {
    let started = {
        let command = Arc::clone(&command);
        thread::Builder::new().name("shell".into()).spawn(move || {
            let ended = AssertUnwindSafe(|| look_after(&command, paused, || None));
            let ended = panic::catch_unwind(ended).unwrap_or_else(|_| Some(failure(CRASHED)));
            if let Some(outcome) = ended {
                command.remove_folder();
                command.has_ended(outcome);
            }
        })
    };
    if let Err(problem) = started {
        // It has ended because of that.
        let name = in_short(command.text());
        let text = format!("This was stopped: {name}\nNobody could look after it: {problem}");
        command.has_ended(failure(text));
    }
}

/// Nobody can see what happens in a container, in WSL or on another computer.
const ELSEWHERE: &str = "If it was only waiting for something elsewhere, that may still go on.";

const NO_FOLDER: &str =
    "The command didn't run, because its folder doesn't exist or can't be entered";

/// What the agent has to know about the end of a command whose call has returned before. It gets this
/// much later, and next to other things, so it has to say what it's about. Users only see the first line
/// at first, so that one says how it has ended.
fn end_of(command: &Watched, over: Over) -> ToolOutcome {
    let Over {
        ran,
        output: rest,
        took,
        news,
    } = over;
    let name = in_short(command.text());
    let ran = match ran {
        Ok(ran) => ran,
        Err(trouble) => {
            let text = with_line_end(rest.text);
            let problem = trouble.says();
            return failure(format!("This has ended: {name}\n{text}{problem}"));
        }
    };
    let meaning = ran.meaning(command.text(), &rest.text);
    let inside = ran.inside(meaning, took, &rest, command);
    let after = in_words(took);
    let how = match ran.end {
        End::Exited(code) => {
            let code = exit_code(code, meaning);
            let but = inside.but.map(|but| format!(", but {but}"));
            let but = but.unwrap_or_default();
            format!("has ended after {after} with exit code {code}{but}")
        }
        End::TimedOut => format!(
            "was stopped after its limit of {} s",
            command.expected_seconds()
        ),
        // The agent hears why from somebody who knows that.
        End::Stopped => format!("was stopped after {after}"),
    };
    let why = || {
        if let Some(waited) = command.waited_in_vain() {
            return Some(format!("{waited}\n"));
        }
        command
            .why_stopped()
            .map(|why| match command.did_nothing() {
                true => format!("{why} {ELSEWHERE}\n"),
                false => format!("{why}\n"),
            })
    };
    let why = (ran.end == End::TimedOut).then(why).flatten();
    let more = ran.what_else().map(|more| format!("{more}\n"));
    let mut details = ran.details(meaning, took, &rest, &inside.checks);
    add_to(&mut details, news.details);
    let text = format!(
        "This {how}: {name}\n{}{}{}{}{}",
        why.unwrap_or_default(),
        with_line_end(rest.text),
        with_line_end(news.text),
        more.unwrap_or_default(),
        command.output().place(),
    );
    ToolOutcome {
        parts: vec![Part::Text(text)],
        is_error: ran.is_error(meaning),
        details,
        ..ToolOutcome::default()
    }
}

fn add_to(details: &mut Value, more: Map<String, Value>) {
    if let Value::Object(details) = details {
        details.extend(more);
    }
}

/// The same for a task that has done hardly anything for a long time. It may hang. Or it's a server that
/// the agent has taken for a task, and then everybody would wait for its end.
fn silence_of(command: &Watched, id: &str) -> String {
    let output = command.output();
    let does_little = match command.used() {
        Some(_) => ", but uses hardly any processor time",
        None => "",
    };
    format!(
        "This has printed nothing for {}: {}\n{}It's still running{does_little}. Find out if it still \
         works. If it hangs, stop it: sepulkit running --stop {id}\nIf it's fine, for example because \
         it's a server, there's nothing to do. You're told when it has ended.\n{}",
        in_words(output.silence()),
        in_short(command.text()),
        with_line_end(output.latest(output::LAST)),
        output.place(),
    )
}

/// One line, to tell it from other commands.
fn in_short(command: &str) -> String {
    const LONGEST: usize = 200;
    let mut lines = command.lines().map(str::trim).filter(|it| !it.is_empty());
    let line = lines.next().unwrap_or_default();
    let end = line.floor_char_boundary(LONGEST);
    let is_all = end == line.len() && lines.next().is_none();
    format!("`{}{}`", &line[..end], if is_all { "" } else { " …" })
}

fn in_words(time: Duration) -> String {
    let seconds = time.as_secs_f64().round().max(1.0) as u64;
    match seconds {
        0..120 => format!("{seconds} s"),
        120..7_200 => format!("{} min", seconds.div_ceil(60)),
        _ => format!("{} h {} min", seconds / 3_600, seconds % 3_600 / 60),
    }
}

/// What's known about single programs of a command.
struct Inside {
    /// The tests, lints and builds in there, and how they have gone.
    checks: Vec<Run>,
    /// What has failed in there, if the command hasn't.
    but: Option<String>,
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
            left: finished.left,
            about_shell: None,
            changes: None,
            programs: finished.programs,
            pipe: Vec::new(),
            folder: None,
        }
    }

    /// Some programs end with 1 although nothing is wrong.
    fn meaning(&self, command: &str, output: &str) -> Option<&'static str> {
        match self.end {
            End::Exited(1) if !self.is_from_shell => meaning::of_one(command, LANGUAGE, output),
            _ => None,
        }
    }

    fn is_error(&self, meaning: Option<&str>) -> bool {
        self.end != End::Exited(0) && meaning.is_none()
    }

    /// The last lines of a result. For `but`, see [`Inside`].
    fn how_it_ended(
        &self,
        meaning: Option<&str>,
        but: Option<String>,
        command: &Watched,
    ) -> String {
        let more = self.what_else().map(|more| format!("\n{more}"));
        let rest = || " Everything it had started was stopped, too.".into();
        match self.end {
            End::Exited(code) => {
                let but = but.map(|but| format!(". But {but}.")).unwrap_or_default();
                let code = exit_code(code, meaning);
                format!("Exit code: {code}{but}{}", more.unwrap_or_default())
            }
            End::Stopped => format!("The command was interrupted.{}", more.unwrap_or_else(rest)),
            End::TimedOut => {
                let limit = command.expected_seconds();
                let how = format!("The command was stopped after its limit of {limit} s.");
                if let Some(waited) = command.waited_in_vain() {
                    return format!("{how} {waited}");
                }
                let why = command.why_stopped().map(|why| format!(" {why}"));
                let elsewhere = command.did_nothing().then(|| format!(" {ELSEWHERE}"));
                [Some(how), why, Some(more.unwrap_or_else(rest)), elsewhere]
                    .into_iter()
                    .flatten()
                    .collect()
            }
        }
    }

    /// A line about what else it had started, if there's something to say.
    fn what_else(&self) -> Option<String> {
        match self.end {
            _ if self.survivors => Some(
                "Something that the command had started didn't stop when it was told to.".into(),
            ),
            End::Exited(_) => stopped_with_it(&self.left_running),
            End::TimedOut | End::Stopped => None,
        }
    }

    /// For the user interface.
    fn details(
        &self,
        meaning: Option<&str>,
        took: Duration,
        output: &Collected,
        checks: &[Run],
    ) -> Value {
        let mut details = json!({
            "ended": match self.end {
                End::Exited(_) => "exited",
                End::TimedOut => "timed_out",
                End::Stopped => "stopped",
            },
            "exit_code": match self.end {
                End::Exited(code) => Some(code),
                _ => None,
            },
            // Only there if it isn't 0 and still no failure, such as `nothing found`.
            "exit_code_means": meaning,
            "seconds": took.as_secs_f64(),
            "full_output": output.file.as_ref().map(|file| file.to_string_lossy()),
        });
        if !checks.is_empty() {
            details["checks"] = json!(checks);
        }
        if self.programs.as_ref().is_some_and(|it| it.has_gaps) {
            // So there may have been other checks.
            details["missed_programs"] = true.into();
        }
        details
    }

    fn inside(
        &self,
        meaning: Option<&str>,
        took: Duration,
        output: &Collected,
        command: &Watched,
    ) -> Inside {
        let now = SystemTime::now();
        let begun = now.checked_sub(took).unwrap_or(now);
        let end = checks::End {
            code: match self.end {
                End::Exited(code) => Some(code),
                End::TimedOut | End::Stopped => None,
            },
            pipe: &self.pipe,
            has_moved: self
                .folder
                .as_ref()
                .is_some_and(|it| Some(&**it) != command.place()),
        };
        let about = About::new(command.text());
        let named = || about.runs(&end, command.place(), begun.into(), now.into());
        let Seen {
            mut checks,
            scripts,
        } = match &self.programs {
            Some(programs) => {
                let was_cut = about.was_cut(|| output.whole());
                checks::seen(programs, &about, was_cut, named)
            }
            None => Seen {
                checks: named(),
                scripts: about.scripts(&end),
            },
        };
        // If there are several, nobody can tell whose they are.
        let mut tests = checks
            .iter_mut()
            .filter(|run| run.is_test && !run.was_stopped);
        if let (Some(only), None) = (tests.next(), tests.next()) {
            let whole = output.whole().filter(|output| about.shows_all(output));
            only.tests = whole.and_then(|output| checks::count_tests(&only.name, &output));
        }
        let but = || checks::what_has_failed(&checks, &scripts, |code| exit_code(code, None));
        let but = (!self.is_error(meaning)).then(but).flatten();
        Inside { checks, but }
    }
}

/// With what it means, if there's more to know.
fn exit_code(code: i32, meaning: Option<&str>) -> String {
    match meaning {
        _ if code < -0xffff => format!("{code} (0x{:08X})", code.cast_unsigned()),
        Some(meaning) => format!("{code} ({meaning})"),
        None => code.to_string(),
    }
}

/// Without this, an agent believes that its build goes on in the background, and promises to say when
/// it's done.
fn stopped_with_it(left_running: &[String]) -> Option<String> {
    const MOST: usize = 5;
    const LONGEST: usize = 100;
    if left_running.is_empty() {
        return None;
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
    Some(format!(
        "Stopped, because this command has ended: {}. If something has to go on, run it in a call of \
         its own, with `background`.",
        names.join(", ")
    ))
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
