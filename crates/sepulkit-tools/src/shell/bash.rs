//! Commands for bash.

use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Stdio,
};

use super::{Changes, Command, Ran, Snapshot, Trouble, Went, changes};
use crate::{
    checks,
    irreversible::Language,
    process::{Launch, Outcome, Paused, Running, Variables, Watch},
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
///
/// Behind the folder is what the command has left running: the list of its jobs, and the number of the
/// last process that it has started in the background, because `disown` takes that one off the list.
/// What was just told to end gets a moment for it.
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
    unset __sepulkit_folder __sepulkit_pair __sepulkit_status __sepulkit_pipe; \
    __sepulkit_report() { \
      if [ -z \"${__sepulkit_reported-}\" ]; then \
        __sepulkit_reported=1; \
        local IFS=$'\\n' __sepulkit_names __sepulkit_name; \
        local __sepulkit_jobs= __sepulkit_last= __sepulkit_looks=0; \
        __sepulkit_names=$(builtin compgen -e) || return; \
        while [ -n \"$!\" ]; do \
          __sepulkit_jobs=$(LC_ALL=C; builtin jobs -r); \
          __sepulkit_last=; builtin kill -0 \"$!\" && __sepulkit_last=$!; \
          [ -n \"$__sepulkit_jobs$__sepulkit_last\" ] || break; \
          [ $((__sepulkit_looks += 1)) -lt 5 ] || break; \
          command sleep 0.05; \
        done 2>/dev/null; \
        builtin printf '%s\\0:%s\\0:%s\\0' \"$PWD\" \"$__sepulkit_jobs\" \"$__sepulkit_last\"; \
        if [ ${#FUNCNAME[@]} -gt 1 ]; then builtin printf '?\\0'; __sepulkit_names=; fi; \
        if [ -n \"${__sepulkit_pipe-}\" ]; then \
          builtin printf '__sepulkit_pipe=%s\\0' \"$__sepulkit_pipe\"; \
        fi; \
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
    { __sepulkit_status=${__sepulkit_status:-$?}; set +xveuf; trap - DEBUG ERR RETURN; } >/dev/null 2>&1; \
    __sepulkit_report; exit $__sepulkit_status";

/// Behind a command, this asks how each part of its last pipe has ended. Once `eval` is through, bash doesn't
/// know that any more.
const ASK: &str = "\n__sepulkit_status=$? __sepulkit_pipe=\"${PIPESTATUS[*]}\"";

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

    /// There's only this one.
    pub fn has_changed(&self) -> bool {
        false
    }

    /// Programs always get what's written there.
    pub fn changes_arguments(&self, _command: &str) -> bool {
        false
    }

    /// Bash starts within milliseconds.
    pub fn warm_up(&self) {}

    /// `begins` is called when the command begins.
    pub fn run(&self, command: &Command, watch: Watch, begins: &dyn Fn()) -> Result<Went, Trouble> {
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
        if checks::About::new(command.text).wants_pipe() {
            message.extend_from_slice(ASK.as_bytes());
        }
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
        begins();
        let finished = match running.finish(&message, watch)? {
            Outcome::Finished(finished) => finished,
            Outcome::Paused(paused) => return Ok(Went::Paused(paused)),
        };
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
        let (mut left_running, mut pipe) = (Vec::new(), Vec::new());
        let changes = report(&finished.notes).map(|report| {
            left_running = report.left_running(command.text);
            pipe.clone_from(&report.pipe);
            // What isn't known stays as it was.
            let variables = report.variables.unwrap_or_else(|| before.clone());
            let folder = report.folder;
            changes(&before, Snapshot { folder, variables })
        });
        Ok(Went::Ended(Ran {
            left_running,
            pipe,
            folder: changes
                .as_ref()
                .map(|changes: &Changes| changes.folder.clone()),
            changes,
            ..Ran::unchanged(finished)
        }))
    }
}

/// Goes on with a command whose call has returned. So it doesn't matter any more what it changes for the
/// next one.
pub fn go_on(paused: Paused, command: &str, watch: Watch) -> Result<Went, Trouble> {
    Ok(match paused.finish(watch)? {
        Outcome::Paused(paused) => Went::Paused(paused),
        Outcome::Finished(finished) => {
            let ran = match report(&finished.notes) {
                Some(report) => Ran {
                    left_running: report.left_running(command),
                    pipe: report.pipe.clone(),
                    folder: Some(report.folder.clone()),
                    ..Ran::unchanged(finished)
                },
                None => Ran::unchanged(finished),
            };
            Went::Ended(ran)
        }
    })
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

/// What `__sepulkit_report` writes.
struct Report<'a> {
    folder: PathBuf,
    /// What `jobs` says about those that still run.
    jobs: &'a str,
    /// The number of a process, if that one still runs.
    last: &'a str,
    /// The exit codes of the last pipe, if somebody has [asked](ASK) for them.
    pipe: Vec<i32>,
    /// `None` if nobody can see them.
    variables: Option<Variables>,
}

impl Report<'_> {
    fn left_running(&self, command: &str) -> Vec<String> {
        let mut all = jobs(self.jobs);
        if all.is_empty() && !self.last.is_empty() && command.contains("disown") {
            all.push(format!("process {}", self.last));
        }
        all
    }
}

/// The commands in the background, as they were written. `jobs` has each of them on a line like
/// `[1]+  Running                 sleep 9 > a &`, with their folder behind it if they have another one.
fn jobs(list: &str) -> Vec<String> {
    let lines = list.lines().filter(|line| line.starts_with('['));
    let commands = lines.filter_map(|line| Some(line.split_once("Running")?.1));
    commands
        .map(|command| {
            command
                .rsplit_once(" &")
                .map_or(command, |(command, _)| command)
        })
        .map(|command| command.trim().to_owned())
        .collect()
}

/// Returns `None` if it isn't complete.
fn report(notes: &[u8]) -> Option<Report<'_>> {
    let mut parts = notes.strip_suffix(b"\0\0")?.split(|byte| *byte == 0);
    // It's empty after `unset PWD`.
    let folder = parts.next().filter(|folder| folder.starts_with(b"/"))?;
    let folder = PathBuf::from(OsStr::from_bytes(folder));
    let mut text = || {
        let text = parts.next()?.strip_prefix(b":")?;
        Some(str::from_utf8(text).unwrap_or_default())
    };
    let (jobs, last) = (text()?, text()?);
    let mut report = Report {
        folder,
        jobs,
        last,
        pipe: Vec::new(),
        variables: None,
    };
    let mut parts = parts.peekable();
    if parts.next_if_eq(&b"?".as_slice()).is_some() {
        return Some(report);
    }
    if let Some(codes) = parts.next_if(|it| it.starts_with(b"__sepulkit_pipe=")) {
        let codes = codes.split(|byte| !byte.is_ascii_digit());
        let codes = codes.filter_map(|code| str::from_utf8(code).ok()?.parse().ok());
        report.pipe = codes.collect();
    }
    let variables = parts.filter_map(|pair| {
        let at = pair.iter().position(|byte| *byte == b'=')?;
        let name = str::from_utf8(&pair[..at]).ok()?;
        is_ordinary(name).then(|| (name, OsStr::from_bytes(&pair[at + 1..])))
    });
    report.variables = Some(variables.collect());
    Some(report)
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
            assert_eq!(report(&output.stderr).is_some(), is_whole);
        }
    }

    #[test]
    fn half_a_report_counts_for_nothing() {
        let whole = b"/a\0:\0:\0PATH=/bin\0A=\0\0";
        let complete = report(whole).unwrap();
        assert_eq!(complete.folder, Path::new("/a"));
        assert_eq!(complete.variables.unwrap().iter().count(), 2);
        assert!(report(b"/a\0:\0:\0?\0\0").is_some_and(|report| report.variables.is_none()));
        assert!(report(b"\0:\0:\0A=\0\0").is_none());
        for length in 0..whole.len() {
            assert!(report(&whole[..length]).is_none(), "{length} bytes");
        }
    }
}
