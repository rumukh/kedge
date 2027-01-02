//! What an agent can do: run commands, and read and change files. What extensions add has a tool of
//! its own, see `sepulkit-extensions`.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use sepulkit_core::{
    message::Part,
    tool::{CallCheck, Tool, ToolOutcome, Workplace},
};
use sepulkit_paths as paths;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

mod access;
mod automations;
pub mod checks;
pub mod diff;
mod edit;
pub mod files;
mod hidden;
mod image;
mod irreversible;
mod keeping;
pub mod media;
pub mod pictures;
mod process;
mod read;
mod recording;
mod shell;
#[cfg(windows)]
mod stranger;
#[cfg(test)]
mod testing;
mod text;
mod trust;

pub use access::{Access, Ended, Kept, Over, Program, Reach};
use automations::KnownAutomations;
pub use automations::{AutomationCall, AutomationEffect, Automations, WorkCall};
use edit::{Edit, Limits, Write};
pub use edit::{file_at, paths_in};
use files::{Journal, Permit};
pub use hidden::{Hidden, INSTEAD};
use keeping::Keeping;
pub use process::{Origin, Server, Thing, ThingRef};
use read::Read;
pub use shell::{
    Commands, Held, Look, Offered, Ongoing, folder as shell_folder, keep_limits_up_to,
    temporary as temporary_folder,
};
pub use shell::{Locks, had_internet, knows_lock};
use shell::{OwnPrograms, Shell};
use trust::CurrentSettings;
pub use trust::{ForStrangers, INTERNET};

/// All the tools of an agent. One set is enough for all sessions.
pub struct Tools {
    shell: Arc<Shell>,
    all: Arc<[Arc<dyn Tool>]>,
    own_programs: OwnPrograms,
    own_settings: Arc<CurrentSettings>,
    keeping: Arc<Keeping>,
    journal: Arc<Journal>,
    locks: Arc<Locks>,
}

impl Tools {
    /// `own_settings` are the files and folders that decide what an agent may do and what it's
    /// told: permissions, the user's instructions, skills. Agents may read them, but only change
    /// them with approval, even in a trusted folder.
    ///
    /// Fails if there's no shell.
    pub fn new(own_settings: Vec<PathBuf>) -> Result<Self, String> {
        Self::with_programs(own_settings, &[], None, None, Hidden::default())
    }

    /// The same, but commands also find the programs in these folders. They come last in `PATH`, so
    /// they're only for computers that don't have them. If one isn't there, everything else works.
    ///
    /// `saved` is the folder for what agents throw away. Without one, nothing of it is saved.
    ///
    /// With `strangers`, commands are locked in where the user doesn't trust the folder, if the system can do that.
    ///
    /// Nobody gets to see what's `hidden`, whatever a command prints.
    pub fn with_programs(
        own_settings: Vec<PathBuf>,
        folders: &[PathBuf],
        saved: Option<PathBuf>,
        strangers: Option<ForStrangers>,
        hidden: Hidden,
    ) -> Result<Self, String> {
        let own_settings = Arc::new(CurrentSettings::new(own_settings));
        let own_programs = OwnPrograms::new(folders);
        let keeping = Arc::new(saved.map(Keeping::new).unwrap_or_default());
        let locks = Arc::new(Locks::new(strangers, own_settings.clone()));
        let shell = Shell::new(
            own_programs.clone(),
            own_settings.clone(),
            keeping.clone(),
            locks.clone(),
            hidden.clone(),
        )?;
        let shell = Arc::new(shell);
        let journal = Arc::<Journal>::default();
        let limits = Arc::new(Limits {
            own_settings: own_settings.clone(),
            locks: locks.clone(),
        });
        let edit = Edit::new(limits.clone(), keeping.clone(), journal.clone());
        let all: [Arc<dyn Tool>; 4] = [
            shell.clone(),
            Arc::new(Read::new(own_settings.clone(), locks.clone())),
            Arc::new(edit),
            Arc::new(Write::new(limits, keeping.clone()).keeping_keys(hidden)),
        ];
        Ok(Self {
            shell,
            all: all.into(),
            own_programs,
            own_settings,
            keeping,
            journal,
            locks,
        })
    }

    /// If this process dies while an agent changes several files at once, the next one finishes it. What it has to know
    /// for that is in this folder, and nobody else may write there.
    ///
    /// First, this finishes what the last process has left, so nobody else may use the folder any more. Returns what
    /// it has done, in words. Without this, such a change can end in the middle.
    pub fn finish_changes(&self, folder: PathBuf) -> Vec<String> {
        let done = files::finish(&folder);
        self.journal.open(folder);
        done
    }

    /// Replaces the list of own settings, for all sessions at once. From then on, every check goes
    /// by the new one.
    ///
    /// This finds out where each of them leads, so it can take as long as the disk needs. No call of
    /// a tool has to wait for it.
    pub fn protect(&self, own_settings: Vec<PathBuf>) {
        self.own_settings.replace(own_settings);
    }

    /// From now on, an agent may only read these files with approval, because keys and passwords of the user are in
    /// there. They should also be among the own settings.
    pub fn guard_keys(&self, files: Vec<PathBuf>) {
        self.own_settings.set_keys(files);
    }

    /// For the code of extensions. The same own settings and programs count for it.
    pub fn access(&self) -> Access {
        let automations = self.shell.automations().clone();
        Access::new(self.own_settings.clone(), &self.own_programs, automations)
    }

    /// For commands that the host runs by itself.
    pub fn commands(&self) -> Commands {
        Commands::new(&self.shell)
    }

    /// The shell that commands are written for, in words for a model: `bash on Linux`.
    pub fn shell(&self) -> &'static str {
        self.shell.name()
    }

    /// Finds out whether commands work here at all, with one that changes nothing. The error is for
    /// the user. Blocks.
    pub fn try_out(&self) -> Result<(), String> {
        self.shell.try_out()
    }

    /// Always the same ones in the same order.
    pub fn all(&self) -> &Arc<[Arc<dyn Tool>]> {
        &self.all
    }

    /// The commands that go on although their calls have returned. They end with these tools at the
    /// latest.
    pub fn ongoing(&self) -> &Ongoing {
        self.shell.ongoing()
    }

    /// Who knows which commands are locked in.
    pub fn locks(&self) -> &Arc<Locks> {
        &self.locks
    }

    /// Deletes what agents have thrown away long ago, and what was only for folders where nobody works any more. Call
    /// this now and then. It blocks.
    pub fn clean(&self) {
        self.keeping.clean(|call| self.ongoing().has(call));
        self.locks.clean();
    }

    /// Makes the next command start faster. Call this when one is likely to come soon, for example
    /// when a prompt arrives. It returns at once.
    pub fn warm_up(&self) {
        self.shell.warm_up();
    }
}

/// The ID of the session whose agent runs this command. The same in `sepulkit-link`.
pub const SESSION_MARK: &str = "SEPULKIT_SESSION";

/// The time zone of whoever that agent works for. The same as in `sepulkit-link`.
pub const ZONE_MARK: &str = "SEPULKIT_TIME_ZONE";

/// The run of an automation that this command is for. The same in `sepulkit-link`.
pub const WORK_MARK: &str = "SEPULKIT_WORK";

/// The call that has started this command. The same in `sepulkit-link`.
pub const CALL_MARK: &str = "SEPULKIT_CALL";

/// The folder of a command that stays in the background as a server. The same in `sepulkit-link`, which says
/// more.
pub const SERVER_MARK: &str = "SEPULKIT_SERVER";

/// The file for images that a command wants to show. The same in `sepulkit-link`, which says more.
pub const IMAGES_MARK: &str = "SEPULKIT_IMAGES";

/// Keeps `sepulkit web` out of the user's own network. The same in `sepulkit-link`.
pub const FAR_MARK: &str = "SEPULKIT_ONLY_FAR";

/// Says that an agent runs this command. The same in `sepulkit-link`.
pub const AGENT_MARK: &str = "SEPULKIT_AGENT";

/// What a call would do, and why the user has to approve it. Each reason is one line.
fn call_check(title: &str, read_only: bool, needs_approval: Option<&str>) -> CallCheck {
    CallCheck {
        title: in_one_line(title),
        read_only,
        needs_approval: needs_approval.map(|reasons| {
            let reasons = reasons.lines().map(in_one_line);
            reasons.collect::<Vec<_>>().join("\n")
        }),
        details: Value::Null,
    }
}

/// Some characters break up a line or turn its order around, and then a command could look like a
/// different one to the person who approves it.
fn in_one_line(text: &str) -> String {
    let is_tricky = |char: char| {
        char.is_control()
            || matches!(
                char,
                '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    };
    text.replace('\t', " ").replace(is_tricky, "\u{fffd}")
}

fn arguments<'a, T: Deserialize<'a>>(value: &'a Value) -> Result<T, String> {
    T::deserialize(value).map_err(|problem| format!("Invalid arguments: {problem}."))
}

/// Whether a path from a model means something else in its shell. If that has gone into a subfolder, the
/// model may believe that `read` and the others start there, too. So their results name the whole path.
fn is_unclear(path: &str, place: &Workplace) -> bool {
    let is_relative = paths::absolute(Path::new(""), path).is_relative();
    let shell = place.shell_folder.as_ref().filter(|_| is_relative);
    let real = |folder: &Path| paths::real(folder).unwrap_or_else(|_| folder.into());
    shell.is_some_and(|shell| {
        paths::away_from(&place.folder, shell).is_some() || real(shell) != real(&place.folder)
    })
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
///
/// If the call is cancelled, this returns soon, even if a network drive doesn't answer any more.
/// The work may still go on then, but without its permit it can't change anything.
async fn blocking<T: Send + 'static>(
    cancel: &CancellationToken,
    work: impl FnOnce(&Permit) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let permit = Arc::new(Permit::default());
    // Also if nobody waits for this function any more.
    let _guard = WithdrawOnDrop(Arc::clone(&permit));
    let theirs = Arc::clone(&permit);
    let work = tokio::task::spawn_blocking(move || work(&theirs));
    let withdrawn = async {
        cancel.cancelled().await;
        permit.is_unused().await
    };
    tokio::select! {
        result = work => {
            result.unwrap_or_else(|_| Err("Sepulkit failed while it did this.".into()))
        }
        is_unused = withdrawn => Err(if is_unused {
            "The call was interrupted before it had changed anything.".into()
        } else {
            "The call was interrupted. Whether it has changed the file isn't known.".into()
        }),
    }
}

struct WithdrawOnDrop(Arc<Permit>);

impl Drop for WithdrawOnDrop {
    fn drop(&mut self) {
        self.0.withdraw();
    }
}

fn failure(problem: impl Into<String>) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(problem.into())],
        is_error: true,
        ..ToolOutcome::default()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sepulkit_core::{
        id::{RequestId, SessionId},
        tool::Workplace,
    };
    use serde_json::json;

    use super::*;

    fn check(tools: &Tools, folder: &std::path::Path, name: &str, arguments: Value) -> CallCheck {
        let place = Workplace {
            session: SessionId::new(),
            request: RequestId::new(),
            folder: folder.into(),
            scratch: folder.join("scratch"),
            trusted: true,
            allows_all: false,
            locks: false,
            is_from_trusted: false,
            internet: false,
            time_zone: None,
            work: None,
            trusted_folder: None,
            state: None,
            shell_folder: None,
            temporary: std::env::temp_dir(),
        };
        let mut all = tools.all().iter();
        let tool = all.find(|tool| tool.spec().name == name).unwrap();
        tool.check(&arguments, &place).unwrap()
    }

    #[test]
    fn own_settings_can_be_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let skill = folder.path().join("skill.md");
        fs::write(&skill, "").unwrap();
        let tools = Tools::new(Vec::new()).unwrap();
        let asks = || {
            [
                ("write", json!({ "path": "skill.md", "content": "" })),
                (
                    "edit",
                    json!({ "path": "skill.md", "old_text": "a", "new_text": "b" }),
                ),
                ("shell", json!({ "command": "echo a > skill.md" })),
            ]
            .map(|(name, arguments)| {
                let check = check(&tools, folder.path(), name, arguments);
                check.needs_approval.is_some()
            })
        };
        assert_eq!(asks(), [false; 3]);
        tools.protect(vec![skill]);
        assert_eq!(asks(), [true; 3]);
        tools.protect(Vec::new());
        assert_eq!(asks(), [false; 3]);
    }

    #[test]
    fn a_title_shows_what_is_there() {
        let folder = tempfile::tempdir().unwrap();
        let tools = Tools::new(Vec::new()).unwrap();
        for (command, expected) in [
            ("a b", "Run a b"),
            ("\n a\tb \r\n\r\n", "Run a b"),
            ("a\nb", "Run a ..."),
            ("a\rb", "Run a ..."),
            (
                "a # \u{202e}b\u{2028}c\x08",
                "Run a # \u{fffd}b\u{fffd}c\u{fffd}",
            ),
        ] {
            let arguments = json!({ "command": command });
            let check = check(&tools, folder.path(), "shell", arguments);
            assert_eq!(check.title, expected);
        }
        let arguments = json!({ "path": "a\u{202e}b", "content": "" });
        let write = check(&tools, folder.path(), "write", arguments);
        assert_eq!(write.title, "Create a\u{fffd}b");
        let arguments = json!({ "command": "ssh host rm -r /a\u{202e}b" });
        let question = check(&tools, folder.path(), "shell", arguments).needs_approval;
        assert!(question.unwrap().contains("a\u{fffd}b"));
    }
}
