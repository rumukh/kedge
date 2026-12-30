//! Commands for bash.

use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use super::{Command, Ran, Snapshot, Trouble, changes};
use crate::{
    irreversible::Language,
    process::{Launch, Running, Stop, Variables},
};

pub const LANGUAGE: Language = Language::Bash;

/// Goes to the folder, sets the variables and runs the command. Then it reports the folder and the
/// exported variables, also after `exit`. A message that breaks off runs nothing, and a report that
/// breaks off counts for nothing.
///
/// All of this is on one line, so that the line numbers in error messages are those of the command.
/// It only uses what's built into bash, even into the old one on macOS. The command may have changed
/// how bash works, for example with `set -ex`, so that's undone before the report, without a trace
/// of it in the output.
///
/// If the command ends in a function, that function's own variables are still there, and nobody can
/// see those behind them. Then the report has `?` instead of the variables.
const START: &str = "\
    IFS= read -r -d '' -u {message} __sepulkit_folder || exit; \
    cd -- \"$__sepulkit_folder\" 2>/dev/null || { printf '!\\0\\0' >&{notes}; exit 1; }; \
    unset OLDPWD; export OLDPWD; \
    while :; do \
      IFS= read -r -d '' -u {message} __sepulkit_pair || exit; \
      case $__sepulkit_pair in \
        '') break ;; \
        *=*) export \"$__sepulkit_pair\" ;; \
        *) unset \"$__sepulkit_pair\" ;; \
      esac; \
    done; \
    IFS= read -r -d '' -u {message} __sepulkit_command || exit; \
    exec {message}<&-; \
    unset __sepulkit_folder __sepulkit_pair; \
    __sepulkit_report() { \
      if [ -z \"${__sepulkit_reported-}\" ]; then \
        __sepulkit_reported=1; \
        local IFS=$'\\n' __sepulkit_names __sepulkit_name; \
        __sepulkit_names=$(builtin compgen -e) || return; \
        builtin printf '%s\\0' \"$PWD\"; \
        if [ ${#FUNCNAME[@]} -gt 1 ]; then builtin printf '?\\0'; __sepulkit_names=; fi; \
        for __sepulkit_name in $__sepulkit_names; do \
          if [ -n \"${!__sepulkit_name+set}\" ]; then \
            builtin printf '%s=%s\\0' \"$__sepulkit_name\" \"${!__sepulkit_name}\"; \
          fi; \
        done; \
        builtin printf '\\0'; \
      fi >&{notes}; \
    }; \
    trap '{ set +xveuf; trap - DEBUG ERR RETURN; } >/dev/null 2>&1; __sepulkit_report' EXIT; \
    eval \"$__sepulkit_command\"; \
    { __sepulkit_status=$?; set +xveuf; trap - DEBUG ERR RETURN; } >/dev/null 2>&1; \
    __sepulkit_report; exit $__sepulkit_status";

/// Whether a variable can carry over. Some names aren't possible in bash, and some belong to bash.
fn is_ordinary(name: &str) -> bool {
    const OWN: [&str; 10] = [
        "_",
        "SHLVL",
        "PWD",
        "IFS",
        "SHELLOPTS",
        "BASHOPTS",
        "BASH_VERSINFO",
        "UID",
        "EUID",
        "PPID",
    ];
    !name.is_empty()
        && !name.starts_with(|first: char| first.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !name.starts_with("__sepulkit")
        && !OWN.contains(&name)
}

pub struct Interpreter {
    program: PathBuf,
    variables: Variables,
    pub description: &'static str,
}

impl Interpreter {
    pub fn find(mut variables: Variables) -> Result<Self, String> {
        // Where we were before doesn't matter to a command.
        variables.remove("OLDPWD");
        let path = variables.get("PATH").unwrap_or_default().to_owned();
        let program = env::split_paths(&path)
            .chain(["/bin".into(), "/usr/bin".into(), "/usr/local/bin".into()])
            .map(|folder| folder.join("bash"))
            .find(|program| program.is_absolute() && program.is_file() && is_complete(program))
            .ok_or("Sepulkit needs bash, and it isn't installed.")?;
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

    /// Programs always get what's written there.
    pub fn changes_arguments(&self, _command: &str) -> bool {
        false
    }

    /// Bash starts within milliseconds.
    pub fn warm_up(&self) {}

    pub fn run(
        &self,
        command: &Command,
        limit: Duration,
        stop: &Stop,
        output: impl FnMut(Option<&[u8]>),
    ) -> Result<Ran, Trouble> {
        // The folder and the variables take the same way as the command. If bash had to start with
        // them, one that's too long would keep it from starting ever again.
        let mut message = command.folder.as_os_str().as_bytes().to_vec();
        message.push(0);
        for (name, value) in command
            .variables
            .iter()
            .filter(|(name, _)| is_ordinary(name))
        {
            message.extend_from_slice(name.as_bytes());
            if let Some(value) = value {
                message.push(b'=');
                message.extend_from_slice(value.as_bytes());
            }
            message.push(0);
        }
        message.push(0);
        message.extend_from_slice(command.text.as_bytes());
        message.push(0);

        let running = Running::start(&Launch {
            is_plain: false,
            program: self.program.as_os_str(),
            arguments: &|channels| {
                let start = START
                    .replace("{message}", &channels.message.to_string())
                    .replace("{notes}", &channels.notes.to_string());
                ["--noprofile", "--norc", "-c", &start, "bash"]
                    .map(OsString::from)
                    .into()
            },
            folder: Path::new("/"),
            variables: &self.variables,
        })?;
        let finished = running.finish(&message, limit, stop, output)?;
        if finished.notes == b"!\0\0" {
            return Err(Trouble::Folder);
        }
        let mut before = self.variables.clone();
        before.change(command.variables);
        // Bash doesn't report the others, and that doesn't mean that they're gone.
        let before: Variables = before
            .iter()
            .filter(|(name, _)| name.to_str().is_some_and(is_ordinary))
            .collect();
        let changes = snapshot(&finished.notes).map(|(folder, variables)| {
            // What isn't known stays as it was.
            let variables = variables.unwrap_or_else(|| before.clone());
            changes(&before, Snapshot { folder, variables })
        });
        Ok(Ran {
            changes,
            ..Ran::unchanged(finished)
        })
    }
}

/// Whether this bash can list its variables. Some are built without that.
fn is_complete(program: &Path) -> bool {
    let test = ["--noprofile", "--norc", "-c", "compgen -e", "bash"];
    let output = std::process::Command::new(program)
        .args(test)
        .env("SEPULKIT_TEST", "1")
        .stdin(Stdio::null())
        .output();
    output.is_ok_and(|output| {
        output
            .stdout
            .split(|byte| *byte == b'\n')
            .any(|name| name == b"SEPULKIT_TEST")
    })
}

/// The folder and the variables. Returns `None` if the report isn't complete.
fn snapshot(notes: &[u8]) -> Option<(PathBuf, Option<Variables>)> {
    let mut parts = notes.strip_suffix(b"\0\0")?.split(|byte| *byte == 0);
    // It's empty after `unset PWD`.
    let folder = parts.next().filter(|folder| folder.starts_with(b"/"))?;
    let folder = PathBuf::from(OsStr::from_bytes(folder));
    let mut parts = parts.peekable();
    if parts.next_if_eq(&b"?".as_slice()).is_some() {
        return Some((folder, None));
    }
    let variables = parts.filter_map(|pair| {
        let at = pair.iter().position(|byte| *byte == b'=')?;
        let name = str::from_utf8(&pair[..at]).ok()?;
        is_ordinary(name).then(|| (name, OsStr::from_bytes(&pair[at + 1..])))
    });
    Some((folder, Some(variables.collect())))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// If we're killed while the command is on its way, half of it may arrive. `rm -r a/b` could
    /// become `rm -r a`.
    #[test]
    fn half_a_message_runs_nothing() {
        let whole = b"/\0SEPULKIT_X=1\0\0echo $SEPULKIT_X there\0";
        let start = START.replace("{message}", "0").replace("{notes}", "2");
        for length in 0..=whole.len() {
            let mut bash = std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", &start])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // It may have given up already.
            let _ = bash.stdin.take().unwrap().write_all(&whole[..length]);
            let output = bash.wait_with_output().unwrap();
            let is_whole = length == whole.len();
            let expected = if is_whole { &b"1 there\n"[..] } else { b"" };
            assert_eq!(output.stdout, expected, "{length} bytes");
            assert_eq!(snapshot(&output.stderr).is_some(), is_whole);
        }
    }

    #[test]
    fn half_a_report_counts_for_nothing() {
        let whole = b"/a\0PATH=/bin\0A=\0\0";
        let (folder, variables) = snapshot(whole).unwrap();
        assert_eq!(folder, Path::new("/a"));
        assert_eq!(variables.unwrap().iter().count(), 2);
        assert!(snapshot(b"/a\0?\0\0").is_some_and(|(_, variables)| variables.is_none()));
        assert!(snapshot(b"\0A=\0\0").is_none());
        for length in 0..whole.len() {
            assert!(snapshot(&whole[..length]).is_none(), "{length} bytes");
        }
    }
}
