//! Commands for bash.

use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    time::Duration,
};

use super::{Command, Ran, Snapshot, changes};
use crate::{
    irreversible::Language,
    process::{Launch, Running, Stop, Variables},
};

pub const LANGUAGE: Language = Language::Bash;

/// Reads the command, runs it and reports the folder and the exported variables, also after
/// `exit`. All of this is on one line, so that the line numbers in error messages are those of
/// the command. It only uses what's built into bash, even into the old one on macOS.
const START: &str = "IFS= read -r -d '' -u {message} __kedge_command; exec {message}<&-; \
     __kedge_report() { \
       if [ -z \"${__kedge_reported-}\" ]; then \
         __kedge_reported=1; \
         local IFS=$'\\n' name; \
         printf '%s\\0' \"$PWD\"; \
         for name in $(compgen -e); do \
           if [ -n \"${!name+set}\" ]; then printf '%s=%s\\0' \"$name\" \"${!name}\"; fi; \
         done; \
       fi >&{notes}; \
     }; \
     trap __kedge_report EXIT; \
     eval \"$__kedge_command\"; \
     __kedge_status=$?; __kedge_report; exit $__kedge_status";

/// Whether bash can have a variable with this name, and doesn't change it by itself.
fn is_ordinary(name: &str) -> bool {
    !name.starts_with(|first: char| first.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !["_", "SHLVL", "PWD"].contains(&name)
}

pub struct Interpreter {
    program: PathBuf,
    variables: Variables,
    pub description: &'static str,
}

impl Interpreter {
    pub fn find(variables: Variables) -> Result<Self, String> {
        let path = variables.get("PATH").unwrap_or_default().to_owned();
        let program = env::split_paths(&path)
            .chain(["/bin".into(), "/usr/bin".into(), "/usr/local/bin".into()])
            .map(|folder| folder.join("bash"))
            .find(|program| program.is_absolute() && program.is_file())
            .ok_or("Kedge needs bash, and it isn't installed.")?;
        Ok(Self {
            program,
            variables,
            description: if cfg!(target_os = "macos") {
                "bash on macOS"
            } else {
                "bash on Linux"
            },
        })
    }

    /// Those that commands start with.
    pub fn variables(&self) -> &Variables {
        &self.variables
    }

    /// Bash starts within milliseconds.
    pub fn warm_up(&self) {}

    pub fn run(
        &self,
        command: &Command,
        limit: Duration,
        stop: &Stop,
        output: impl FnMut(Option<&[u8]>),
    ) -> io::Result<Ran> {
        let mut variables = self.variables.clone();
        variables.change(command.variables);
        // Without it, bash would replace the name of a folder with what a link in it points to.
        variables.set("PWD", command.folder);
        let running = Running::start(&Launch {
            program: self.program.as_os_str(),
            arguments: &|channels| {
                let start = START
                    .replace("{message}", &channels.message.to_string())
                    .replace("{notes}", &channels.notes.to_string());
                ["--noprofile", "--norc", "-c", &start, "bash"]
                    .map(OsString::from)
                    .into()
            },
            folder: command.folder,
            variables: &variables,
        })?;
        let message = [command.text.as_bytes(), b"\0"].concat();
        let finished = running.finish(&message, limit, stop, output)?;
        // Bash doesn't report the others, and that doesn't mean that they're gone.
        let before = variables
            .iter()
            .filter(|(name, _)| name.to_str().is_some_and(is_ordinary))
            .collect();
        let changes = snapshot(&finished.notes).map(|after| changes(&before, after));
        Ok(Ran {
            changes,
            ..Ran::unchanged(finished)
        })
    }
}

fn snapshot(notes: &[u8]) -> Option<Snapshot> {
    let mut parts = notes.strip_suffix(b"\0")?.split(|byte| *byte == 0);
    let folder = parts.next()?;
    let variables = parts.filter_map(|pair| {
        let at = pair.iter().position(|byte| *byte == b'=')?;
        let name = str::from_utf8(&pair[..at]).ok()?;
        is_ordinary(name).then(|| (name, OsStr::from_bytes(&pair[at + 1..])))
    });
    Some(Snapshot {
        folder: OsStr::from_bytes(folder).into(),
        variables: variables.collect(),
    })
}
