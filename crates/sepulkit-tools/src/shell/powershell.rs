//! Commands for PowerShell.

use std::{
    borrow::Cow,
    cell::Cell,
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::{Command, Ran, Snapshot, Trouble, Went, changes};
use crate::{
    irreversible::Language,
    process::{
        self, Channels, End, Launch, Lock, Outcome, Paused, Progress, Running, Variables, Watch,
    },
    stranger::{self, Stranger},
};

pub const LANGUAGE: Language = Language::PowerShell;

const START: &str = include_str!("powershell.ps1");

const OLD: &str = "Windows PowerShell 5.1 (which has no `&&`, `||` and `?:`)";

/// What helps if Windows is stuck. We don't do it ourselves, and agents shouldn't either: it needs an
/// administrator, and everybody on the computer shares this service.
macro_rules! way_out {
    () => {
        "For the user, who has to do this in Windows PowerShell as administrator (not in PowerShell 7), or else \
         restart the computer:\n\
         \n\
         Stop-Process -Force -Id (Get-CimInstance Win32_Service -Filter \"Name='Appinfo'\").ProcessId\n\
         Start-Sleep 2\n\
         Start-Service Appinfo\n\
         \n"
    };
}

/// For an agent that only knows this one. The user sees the last line first, and the rest when they open the
/// call.
///
/// Small models go by the last sentence. When it said to call this again, they hardly ever told the user. And
/// without "Don't wait", some of them stopped working.
const CHANGED: &str = concat!(
    "Windows is stuck, and can't start PowerShell 7 from the Store. Until the user has freed it, commands run in \
     Windows PowerShell 5.1. That one has no `&&`, `||` and `?:`, and uses other encodings for files unless you \
     say `-Encoding utf8`. Don't wait for the user. Call this one again if it's right for 5.1, and do your \
     work.\n\
     \n",
    way_out!(),
    "This command hasn't run, because Windows is stuck. What helps is in here. When you're done, remind the user \
     of it."
);

/// For an agent that has heard that, as soon as it isn't true any more.
const BACK: &str = "PowerShell 7 works again, so from now on, commands run in that one. This command hasn't run. \
                    Call it again if it's right for PowerShell 7, too.";

/// For an agent that wonders. It may not have that in its conversation any more.
const WHY: &str = concat!(
    "Commands run in Windows PowerShell 5.1 at the moment, because Windows is stuck and can't start PowerShell 7 \
     from the Store. Whoever starts `pwsh` hangs.\n\
     \n",
    way_out!()
);

/// In a lock, PowerShell can't find out where the letters of drives on other computers lead. It complains about that
/// before it does anything else, each time that it starts. So ours says when that's over.
const READY: u8 = 30;
const SAY_READY: &str = "[Console]::Error.Write([char]30)\n";

/// How many PowerShells wait for a command. They're for commands that come in quick succession.
const SPARES: usize = 2;

/// How long PowerShell may take to start. Usually it's a second.
const LONGEST_START: Duration = Duration::from_secs(120);

/// How long they wait, counted from the last command. Each one takes 50 to 70 MB.
const KEEP: Duration = Duration::from_secs(5 * 60);

/// Starting PowerShell takes about half a second, so this keeps some that have already started.
/// Each of them still runs only one command.
pub struct Interpreter {
    launcher: Arc<Launcher>,
    pub description: &'static str,
    /// The one that comes with Windows, for as long as Windows can't start this one.
    other: OnceLock<Option<Box<Interpreter>>>,
}

struct Launcher {
    program: OsString,
    variables: Variables,
    /// Where they wait.
    folder: PathBuf,
    lock: Option<Lock>,
    /// How many of them.
    most: usize,
    spares: Mutex<Spares>,
    changed: Condvar,
    /// Whether Windows was stuck when somebody last tried to start one.
    is_stuck: AtomicBool,
    /// Whether it's as if Windows were stuck.
    #[cfg(test)]
    acts_stuck: AtomicBool,
    /// How much longer each start takes.
    #[cfg(test)]
    delay: Mutex<Duration>,
}

#[derive(Default)]
struct Spares {
    waiting: Vec<Running>,
    /// Until when to keep them. `None` if nobody takes care of them.
    keep: Option<Instant>,
}

impl Interpreter {
    pub fn find(variables: Variables) -> Result<Self, String> {
        Self::new(&variables)
            .or_else(|| Self::old(variables))
            .ok_or("PowerShell isn't installed.".into())
    }

    /// PowerShell 7, wherever it's installed.
    pub fn new(variables: &Variables) -> Option<Self> {
        let path = variables.get("PATH").unwrap_or_default();
        let in_path = env::split_paths(path).map(|folder| folder.join("pwsh.exe"));
        let usual = variables
            .get("ProgramFiles")
            .map(|folder| Path::new(folder).join("PowerShell\\7\\pwsh.exe"));
        // What the Store puts into the path isn't a normal file. Looking at what's behind it fails.
        let program = in_path
            .chain(usual)
            .find(|program| program.is_absolute() && fs::symlink_metadata(program).is_ok())?;
        Some(Self::with(
            program,
            variables.clone(),
            "PowerShell 7 on Windows",
        ))
    }

    /// The one that comes with Windows.
    pub fn old(mut variables: Variables) -> Option<Self> {
        // If we were started from PowerShell 7, this leads to modules that don't work here.
        // PowerShell sets it by itself.
        variables.remove("PSModulePath");
        let system = Path::new(variables.get("SystemRoot")?);
        let program = system.join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        program
            .is_file()
            .then(|| Self::with(program, variables, OLD))
    }

    /// Whether programs may get other arguments than those that are written there. The one that comes with
    /// Windows leaves out empty ones and doesn't mask quotation marks. The new one only does that if it's
    /// told to.
    pub fn changes_arguments(&self, command: &str) -> bool {
        let wish = "psnativecommandargumentpassing";
        self.description == OLD || self.other().is_some() || command.to_lowercase().contains(wish)
    }

    /// The one that commands run in at the moment, if it isn't this one. For the one that comes with Windows,
    /// there's no other, whatever happens. And for one in a lock, the other one would be outside of that.
    fn other(&self) -> Option<&Self> {
        let is_stuck = self.launcher.is_stuck.load(Ordering::SeqCst);
        if self.description == OLD || !is_stuck || self.launcher.lock.is_some() {
            return None;
        }
        let old = || Self::old(self.launcher.variables.clone()).map(Box::new);
        self.other.get_or_init(old).as_deref()
    }

    fn with(program: PathBuf, variables: Variables, description: &'static str) -> Self {
        Self {
            launcher: Arc::new(Launcher::new(program, variables)),
            description,
            other: OnceLock::new(),
        }
    }

    /// The same one in a lock, where `folder` has one that fits in. `None` if it has to be
    /// [downloaded](stranger::powershell::download) first.
    pub fn program_for_lock(&self, folder: &Path) -> Option<PathBuf> {
        let Launcher {
            program, variables, ..
        } = &*self.launcher;
        stranger::powershell::find(Path::new(program), variables, folder)
    }

    /// All of its commands are in this lock, and the PowerShells that wait for them, too. They end with it.
    pub fn in_lock(&self, program: PathBuf, stranger: &Stranger, lock: Lock) -> Self {
        Self {
            launcher: Arc::new(Launcher {
                folder: stranger.temporary.clone(),
                lock: Some(lock),
                // That's only for one session.
                most: 1,
                ..Launcher::new(program, stranger.variables.clone())
            }),
            description: self.description,
            other: OnceLock::new(),
        }
    }

    /// Whether its lock still keeps to its rights, see [`Lock::holds`].
    pub fn holds(&self) -> bool {
        self.launcher.lock.as_ref().is_none_or(Lock::holds)
    }

    /// Those that commands start with.
    pub fn variables(&self) -> &Variables {
        &self.launcher.variables
    }

    pub fn warm_up(&self) {
        if let Some(other) = self.other() {
            other.warm_up();
        }
        self.warm_up_this_one();
    }

    /// While Windows is stuck, this comes to nothing at once. So it also finds out when the user has freed it.
    fn warm_up_this_one(&self) {
        let mut spares = self.launcher.spares();
        let keeper_exists = spares.keep.is_some();
        spares.keep = Some(Instant::now() + KEEP);
        drop(spares);
        self.launcher.changed.notify_all();
        if !keeper_exists {
            let launcher = Arc::clone(&self.launcher);
            let keeper = thread::Builder::new().name("spare shells".into());
            if keeper.spawn(move || launcher.keep_spares()).is_err() {
                self.launcher.spares().keep = None;
            }
        }
    }

    /// `begins` is called when the command begins, because PowerShell may have to start before that.
    ///
    /// While Windows can't start this one, the other one is used. But whoever has written a command has to know
    /// that before it runs, and also when that's over.
    pub fn run(&self, command: &Command, watch: Watch, begins: &dyn Fn()) -> Result<Went, Trouble> {
        if let Some(other) = self.other() {
            if command.knows_other.is_some_and(|it| !it.replace(true)) {
                return Err(Trouble::Changed(CHANGED));
            }
            self.warm_up_this_one();
            let mut went = other.run(command, watch, begins)?;
            if let Went::Ended(ran) = &mut went
                && asks_which(command.text)
            {
                ran.about_shell = Some(WHY);
            }
            return Ok(went);
        }
        let Watch {
            limit,
            goes_on,
            stop,
            output,
            effort,
            interests,
            stays,
            ..
        } = watch;
        // PowerShell stops practising when it sees the first byte.
        let mut message = b"!".to_vec();
        push_string(&mut message, &command.folder.to_string_lossy());
        let variables = self.launcher.changes(command.variables);
        let count = i32::try_from(variables.len()).unwrap_or(i32::MAX);
        message.extend(count.to_le_bytes());
        for (name, value) in &*variables {
            push_string(&mut message, name);
            match value {
                Some(value) => push_string(&mut message, &format!("={value}")),
                None => push_string(&mut message, "-"),
            }
        }
        push_string(&mut message, command.text);

        let mut spare = self.launcher.take();
        // Once the command runs, there's time to start the next PowerShell. Earlier they would
        // get into each other's way.
        let is_running = Cell::new(false);
        let look_at_notes = |notes: &[u8]| {
            let reports = Reports::new(notes);
            if reports.started && !is_running.replace(true) {
                begins();
                self.warm_up();
            }
            reports.progress()
        };
        loop {
            let is_spare = spare.is_some();
            let running = match spare.take() {
                Some(running) => running,
                None => match self.launcher.start() {
                    Err(_) if self.other().is_some() => {
                        let watch = Watch {
                            limit,
                            goes_on,
                            stop,
                            output,
                            effort,
                            interests,
                            talk: None,
                            stays,
                        };
                        return self.run(command, watch, begins);
                    }
                    started => started?,
                },
            };
            // Only now it's certain that this one works again. A new host doesn't know before that whether
            // Windows is still stuck. The old one has never stopped working.
            if self.description != OLD && command.knows_other.is_some_and(|it| it.replace(false)) {
                self.launcher.spares().waiting.push(running);
                self.warm_up_this_one();
                return Err(Trouble::Changed(BACK));
            }
            // Its own complaints, such as those about the folder, aren't the command's output.
            let mut early = Vec::new();
            let mut is_ready = self.launcher.lock.is_none();
            let mut show = |bytes: Option<&[u8]>| {
                if is_running.get() && is_ready {
                    if !early.is_empty() {
                        output(Some(&std::mem::take(&mut early)));
                    }
                    output(bytes);
                } else {
                    early.extend_from_slice(bytes.unwrap_or_default());
                    if !is_ready && let Some(at) = early.iter().position(|it| *it == READY) {
                        early.drain(..=at);
                        is_ready = true;
                    }
                }
            };
            // The limit is for the command, and not for PowerShell.
            let watch = Watch {
                limit,
                goes_on,
                stop,
                output: &mut show,
                effort,
                interests,
                talk: None,
                stays,
            };
            let finished = match running.finish(&message, LONGEST_START, look_at_notes, watch)? {
                Outcome::Finished(finished) => finished,
                Outcome::Paused(paused) => {
                    output(Some(&early));
                    output(None);
                    return Ok(Went::Paused(paused));
                }
            };
            let reports = Reports::new(&finished.notes);
            if reports.started && !early.is_empty() {
                output(Some(&early));
                output(None);
            }
            if reports.no_folder {
                return Err(Trouble::Folder);
            }
            if !reports.started && finished.end == End::TimedOut {
                return Err(Trouble::Shell(io::Error::other(format!(
                    "it didn't start within {} s",
                    LONGEST_START.as_secs()
                ))));
            }
            if !reports.started
                && let End::Exited(code) = finished.end
            {
                if is_spare {
                    // It died while it was waiting. It would have said so before running
                    // anything, so nothing happens twice.
                    continue;
                }
                return Err(Trouble::Shell(io::Error::other(format!(
                    "it ended with exit code {code} before it had run the command: {}",
                    String::from_utf8_lossy(&early).trim()
                ))));
            }
            let changes = match (reports.before, reports.after) {
                (Some(before), Some(after)) => {
                    let mut before = before.variables;
                    before.change(&variables);
                    // Every shell gets another one, and it has to keep it.
                    before.remove(process::MARK);
                    Some(changes(&before, after))
                }
                _ => None,
            };
            return Ok(Went::Ended(Ran {
                is_from_shell: reports.is_from_shell,
                changes,
                ..Ran::unchanged(finished)
            }));
        }
    }
}

/// Goes on with a command whose call has returned. So it doesn't matter any more what it changes for the
/// next one.
pub fn go_on(paused: Paused, _command: &str, watch: Watch) -> Result<Went, Trouble> {
    let progress = |notes: &[u8]| Reports::new(notes).progress();
    Ok(match paused.finish(progress, watch)? {
        Outcome::Paused(paused) => Went::Paused(paused),
        Outcome::Finished(finished) => Went::Ended(Ran {
            is_from_shell: Reports::new(&finished.notes).is_from_shell,
            ..Ran::unchanged(finished)
        }),
    })
}

#[cfg(test)]
impl Interpreter {
    /// For somebody who has no other one.
    pub fn from_store(variables: Variables) -> Self {
        let program = r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.exe";
        Self::with(program.into(), variables, "PowerShell 7 on Windows")
    }

    /// Whether nobody is starting another one at the moment.
    pub fn has_all_spares(&self) -> bool {
        self.launcher.spares().waiting.len() == self.launcher.most
    }

    pub fn start_one(&self) -> io::Result<Running> {
        self.launcher.start()
    }

    pub fn is_from_store(&self) -> bool {
        process::is_from_store(&self.launcher.program)
    }

    /// From now on, it's as if Windows were stuck, or as if the user had freed it.
    pub fn act_stuck(&self, is_stuck: bool) {
        self.launcher.acts_stuck.store(is_stuck, Ordering::SeqCst);
    }

    /// From now on, each start takes this much longer, as on a busy computer.
    pub fn delay(&self, delay: Duration) {
        *self.launcher.delay.lock().unwrap() = delay;
    }

    pub fn kill_spares(&self) {
        for spare in &mut self.launcher.spares().waiting {
            spare.kill();
        }
    }
}

impl Drop for Interpreter {
    fn drop(&mut self) {
        let mut spares = self.launcher.spares();
        if spares.keep.is_some() {
            spares.keep = Some(Instant::now());
        }
        drop(spares);
        self.launcher.changed.notify_all();
    }
}

impl Launcher {
    fn new(program: PathBuf, mut variables: Variables) -> Self {
        for (name, value) in [
            // We start many of them, and each would report that to Microsoft.
            ("POWERSHELL_TELEMETRY_OPTOUT", "1"),
            // Python can't write all characters into a pipe otherwise.
            ("PYTHONIOENCODING", "utf-8"),
            // `wsl --list` would write UTF-16.
            ("WSL_UTF8", "1"),
        ] {
            if variables.get(name).is_none() {
                variables.set(name, value);
            }
        }
        Self {
            program: program.into(),
            variables,
            // Windows doesn't let anyone delete or rename a folder that a process is in. So nobody should wait in the
            // user's folders.
            folder: env::temp_dir(),
            lock: None,
            most: SPARES,
            spares: Mutex::default(),
            changed: Condvar::new(),
            is_stuck: false.into(),
            #[cfg(test)]
            acts_stuck: false.into(),
            #[cfg(test)]
            delay: Mutex::default(),
        }
    }

    /// What a command has to change, compared with what its PowerShell has. In a lock, Windows has replaced some of ours.
    fn changes<'a>(
        &self,
        wanted: &'a BTreeMap<String, Option<String>>,
    ) -> Cow<'a, BTreeMap<String, Option<String>>> {
        if self.lock.is_none() {
            return Cow::Borrowed(wanted);
        }
        let ours = ["LOCALAPPDATA", "TEMP", "TMP"].into_iter();
        let ours = ours.filter_map(|name| {
            let value = self.variables.get(name)?.to_str()?;
            Some((name.to_owned(), Some(value.to_owned())))
        });
        let wanted = wanted
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()));
        // The name can also be there in another way, such as `Temp`. That one comes later in here, so it counts.
        Cow::Owned(ours.chain(wanted).collect())
    }

    fn start(&self) -> io::Result<Running> {
        let started = self.try_to_start();
        match &started {
            Ok(_) => self.is_stuck.store(false, Ordering::SeqCst),
            Err(problem) if problem.kind() == io::ErrorKind::TimedOut => {
                self.is_stuck.store(true, Ordering::SeqCst);
            }
            // That says nothing about it.
            Err(_) => {}
        }
        started
    }

    fn try_to_start(&self) -> io::Result<Running> {
        #[cfg(test)]
        {
            if self.acts_stuck.load(Ordering::SeqCst) {
                return Err(process::stuck());
            }
            let delay = *self.delay.lock().unwrap();
            thread::sleep(delay);
        }
        Running::start(&Launch {
            is_plain: false,
            program: &self.program,
            arguments: &|channels| {
                let mut script = start_script(channels);
                if self.lock.is_some() {
                    script.insert_str(0, SAY_READY);
                }
                [
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-OutputFormat",
                    "Text",
                    "-Command",
                ]
                .map(OsString::from)
                .into_iter()
                .chain([script.into()])
                .collect()
            },
            folder: &self.folder,
            variables: &self.variables,
            lock: self.lock.as_ref(),
        })
    }

    fn take(&self) -> Option<Running> {
        let mut spares = self.spares();
        loop {
            // The one that has been waiting longest is the most likely to be ready.
            if spares.waiting.is_empty() {
                return None;
            }
            let running = spares.waiting.remove(0);
            if running.is_alive() {
                return Some(running);
            }
        }
    }

    /// Runs on a thread of its own as long as spares are wanted.
    fn keep_spares(&self) {
        let mut spares = self.spares();
        while let Some(keep) = spares.keep {
            let left = keep.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if spares.waiting.len() < self.most {
                drop(spares);
                let started = self.start();
                spares = self.spares();
                match started {
                    Ok(running) => spares.waiting.push(running),
                    // The next command will fail the same way, and then someone sees why.
                    Err(_) => break,
                }
                continue;
            }
            spares = self
                .changed
                .wait_timeout(spares, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        spares.keep = None;
        spares.waiting.clear();
    }

    fn spares(&self) -> MutexGuard<'_, Spares> {
        self.spares.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether a command looks for which PowerShell this is, or starts one itself.
fn asks_which(command: &str) -> bool {
    let command = command.to_ascii_lowercase();
    let mut signs = "$psversiontable $psedition $host.version get-host pwsh".split(' ');
    signs.any(|sign| command.contains(sign))
}

fn start_script(channels: Channels) -> String {
    START
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("{message}", &channels.message.to_string())
        .replace("{notes}", &channels.notes.to_string())
}

/// In the form of .NET's `BinaryReader`: the length, seven bits at a time, then UTF-8.
fn push_string(message: &mut Vec<u8>, text: &str) {
    let mut length = text.len();
    while length > 127 {
        message.push((length & 127) as u8 | 128);
        length >>= 7;
    }
    message.push(length as u8);
    message.extend_from_slice(text.as_bytes());
}

/// The strings that have arrived completely.
fn strings(mut notes: &[u8]) -> Vec<&str> {
    let mut strings = Vec::new();
    loop {
        let mut length = 0;
        let mut digits = 0;
        loop {
            let Some((&byte, rest)) = notes.split_first() else {
                return strings;
            };
            notes = rest;
            length |= usize::from(byte & 127) << (7 * digits);
            digits += 1;
            if byte < 128 || digits == 5 {
                break;
            }
        }
        let Some((text, rest)) = notes.split_at_checked(length) else {
            return strings;
        };
        strings.push(str::from_utf8(text).unwrap_or_default());
        notes = rest;
    }
}

/// What `powershell.ps1` writes.
#[derive(Default)]
struct Reports {
    /// The number of its process.
    shell: usize,
    /// While it's waiting for a command.
    before: Option<Snapshot>,
    /// Whether the command may have done something.
    started: bool,
    /// Whether it couldn't go to the folder. Then nothing has run.
    no_folder: bool,
    /// Only there if PowerShell has nothing left to do.
    exit_code: Option<i32>,
    /// Whether that's about PowerShell itself, and not about a program.
    is_from_shell: bool,
    after: Option<Snapshot>,
}

impl Reports {
    fn new(notes: &[u8]) -> Self {
        let strings = strings(notes);
        let mut reports = Self::default();
        if let Some([shell, before @ ..]) = strings.get(..4) {
            reports.shell = shell.parse().unwrap_or_default();
            reports.before = snapshot(before);
        }
        reports.started = strings.get(4) == Some(&"started");
        reports.no_folder = strings.get(4) == Some(&"folder");
        if let Some([code, after @ ..]) = strings.get(5..9) {
            let own = code.strip_suffix('!');
            reports.is_from_shell = own.is_some();
            reports.exit_code = own.unwrap_or(code).parse().ok();
            reports.after = snapshot(after);
        }
        reports
    }

    fn progress(&self) -> Progress {
        let shell = self.shell;
        match self.exit_code {
            Some(code) => Progress::Done { shell, code },
            None if self.started => Progress::Running { shell },
            None => Progress::Starting,
        }
    }
}

/// The folder, all names and all values. Returns `None` if they don't fit together.
fn snapshot(strings: &[&str]) -> Option<Snapshot> {
    let [folder, names, values] = strings else {
        return None;
    };
    let names: Vec<&str> = names.split('\0').collect();
    let values: Vec<&str> = values.split('\0').collect();
    (names.len() == values.len()).then(|| {
        let mut variables: Variables = names.into_iter().zip(values).collect();
        variables.remove(process::MARK);
        Snapshot {
            folder: folder.into(),
            variables,
        }
    })
}
