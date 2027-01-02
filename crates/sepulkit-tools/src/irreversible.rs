//! Finds commands that can't be undone, before they run.
//!
//! In a trusted folder everything runs without asking, except for such commands: force-pushes,
//! deleting things outside of the project, publishing, deleting repositories and cloud resources,
//! and changing Sepulkit's own permissions.
//!
//! This is a seat belt and not a security boundary. A script can do all of that unseen. What
//! matters is that the usual ways to write such commands are caught, and that it hardly ever asks
//! without a reason. So a command is taken apart like its shell would do it ([`bash`],
//! [`powershell`]), and then followed step by step ([`walk`]), with its folder and its variables.
//! What can only be known by running it doesn't lead to a question. What a program does then
//! depends on its files ([`files`], [`places`]), its arguments ([`rules`]) or the [`code`] in them.

#[cfg(windows)]
use std::collections::BTreeSet;
use std::{
    fs, io, mem,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use sepulkit_saved::Loss;

use crate::{paths, trust::OwnSettings};

mod base64;
mod bash;
mod cmd;
mod code;
mod files;
mod losses;
mod network;
mod outputs;
mod pipes;
mod places;
mod powershell;
mod programs;
mod rules;
#[cfg(test)]
mod tests;
mod walk;

pub use code::behind as code_behind;
pub use pipes::{Pipe, pipes};
pub use programs::{changes_nothing, find_option, inner, is_interpreter, name, shown};
pub use rules::words;

/// `Err` is the reason to ask the user.
type Asks<T = ()> = Result<T, String>;

/// Stands for a part of a value that only running the command would tell.
const UNKNOWN: char = '\0';
/// Stands for the name of something that's in a folder. It isn't known what that is, but it's there.
const SOME: &str = "\0*";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Bash,
    PowerShell,
}

/// Where a command would run.
pub struct Situation<'a> {
    pub language: Language,
    /// What the agent may change as it likes, by its real name.
    pub project: &'a Path,
    /// The session's folder. It can also be one in the project.
    pub session: &'a Path,
    /// The one for files that only this session needs, if there's a session. Also by its real name.
    pub scratch: Option<&'a Path>,
    /// The current folder of the shell.
    pub folder: &'a Path,
    /// The environment variables of the shell.
    pub variable: &'a dyn Fn(&str) -> Option<String>,
    pub start: &'a Start,
    pub own_settings: &'a OwnSettings,
    pub look: &'a dyn Fn(&Path) -> Found,
    /// Reads a small file with settings.
    pub read: &'a dyn Fn(&Path) -> Option<String>,
    pub automation: &'a AboutAutomation<'a>,
    pub work: &'a AboutWork<'a>,
}

/// All of the checkout that a session's folder is in, if the user trusts that as well. Otherwise it's
/// only the folder. Both have to be real. Whoever has a repository for all of their home folder still
/// has other things in there, so that never counts.
pub fn project(folder: &Path, trusted: Option<&Path>, start: &Start) -> PathBuf {
    let is_theirs = |above: &&Path| {
        trusted.is_some_and(|trusted| paths::is_in(above, trusted)) && !start.has_home_in(above)
    };
    let mut above = folder.ancestors().take_while(is_theirs);
    let root = above.find(|above| fs::symlink_metadata(above.join(".git")).is_ok());
    root.unwrap_or(folder).into()
}

/// The content of a file with settings, unless it's on another computer or something else.
pub fn read_settings(folder: &Path, path: &Path) -> Option<String> {
    const LARGEST: u64 = 4 << 20;
    if paths::away_from(folder, path).is_some() {
        return None;
    }
    let is_one = |file: &fs::Metadata| file.is_file() && file.len() <= LARGEST;
    fs::metadata(path).ok().filter(is_one)?;
    fs::read_to_string(path).ok()
}

/// What Sepulkit itself was started with. A command can change the variables for all that follow it, but
/// that moves neither the folder for temporary files nor the one of the user.
#[derive(Default)]
pub struct Start {
    temporary: Vec<PathBuf>,
    home: Option<String>,
    /// The same without links.
    real_home: Option<PathBuf>,
}

impl Start {
    pub fn of(variable: &dyn Fn(&str) -> Option<String>) -> Self {
        let names = match cfg!(windows) {
            true => ["USERPROFILE", "HOME"],
            false => ["HOME", "USERPROFILE"],
        };
        let home = names.iter().find_map(|name| variable(name));
        let local = variable("LOCALAPPDATA").map(|folder| format!("{folder}\\Temp"));
        let usual = ["/tmp", "/var/tmp"].iter().filter(|_| cfg!(unix));
        let folders = ["TMPDIR", "TEMP", "TMP"]
            .iter()
            .filter_map(|name| variable(name));
        let folders = folders.chain(local).chain(usual.map(ToString::to_string));
        // Everything in there can go without a question, so it can't be a folder that has more in it.
        let is_only_for_that = |folder: &PathBuf| {
            let has_home = home
                .as_ref()
                .is_some_and(|home| Path::new(home).starts_with(folder));
            folder.is_absolute() && folder.parent().is_some() && !has_home
        };
        Self {
            temporary: folders
                .map(PathBuf::from)
                .filter(is_only_for_that)
                .collect(),
            real_home: home
                .as_deref()
                .and_then(|it| paths::target(it.as_ref()).ok()),
            home,
        }
    }

    /// Whether the user's home folder is this one, or in it.
    fn has_home_in(&self, folder: &Path) -> bool {
        let home = self.home.as_deref().map(Path::new);
        let mut homes = home.into_iter().chain(self.real_home.as_deref());
        homes.any(|home| home.starts_with(folder))
    }
}

/// Says why the user has to agree to `sepulkit automation`. It gets the folder, whether that's on
/// another computer, the arguments, and those of the calls before it.
pub type AboutAutomation<'a> = dyn Fn(&str, bool, &[String], &[Vec<String>]) -> Option<String> + 'a;

/// Says why the user has to agree that `sepulkit` gives work to an agent. It gets whether that's on another
/// computer, the arguments, and what comes through the pipe.
pub type AboutWork<'a> = dyn Fn(bool, &[String], &[String]) -> Option<String> + 'a;

/// What's at a path.
#[derive(Clone)]
pub struct Found {
    /// Where the path leads if links are followed.
    pub path: PathBuf,
    pub kind: Kind,
    /// Whether it has been there for less than a day. Then it's most likely the agent's own work.
    pub is_recent: bool,
    /// Whether the path itself is only a link.
    pub is_link: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Nothing,
    File,
    Folder,
}

impl Found {
    /// The same for a command that would run in this folder. Nobody looks at another computer before the
    /// user has agreed, because Windows would sign in there. So it only says that something is there,
    /// and that it's somewhere else.
    pub fn from(folder: &Path, path: &Path) -> Self {
        match paths::away_from(folder, path) {
            None => Self::at(path),
            Some(computer) => Self {
                path: PathBuf::from(format!(r"\\{computer}")),
                kind: Kind::File,
                is_recent: false,
                is_link: false,
            },
        }
    }

    pub fn at(path: &Path) -> Self {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);

        let path = paths::without_streams(path);
        let is_link = fs::symlink_metadata(&path).is_ok_and(|it| it.is_symlink());
        let path = paths::target(&path).unwrap_or(path);
        let mut is_recent = false;
        let kind = match fs::metadata(&path) {
            Ok(metadata) => {
                // Not every file system knows when a file was created.
                let since = metadata.created().or_else(|_| metadata.modified());
                let age = since.ok().and_then(|since| since.elapsed().ok());
                is_recent = age.is_some_and(|age| age < DAY);
                if metadata.is_dir() {
                    Kind::Folder
                } else {
                    Kind::File
                }
            }
            Err(problem)
                if [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory]
                    .contains(&problem.kind()) =>
            {
                Kind::Nothing
            }
            // If we may not look at it, something is there.
            Err(_) => Kind::File,
        };
        Self {
            path,
            kind,
            is_recent,
            is_link,
        }
    }

    /// For whoever mustn't look.
    pub fn nothing(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            kind: Kind::Nothing,
            is_recent: false,
            is_link: false,
        }
    }
}

/// Returns why the user has to approve a command, or `None` if it can just run. Each reason has a line
/// of its own.
pub fn why_ask(command: &str, situation: &Situation) -> Option<String> {
    let mut walker = walk::Walker::new(situation);
    walker.go_through(command);
    walker.why_ask()
}

/// The same for a command that's locked in. Only what's in the project can get lost there, so nothing else counts.
pub fn why_ask_in_lock(command: &str, situation: &Situation) -> Option<String> {
    let mut walker = walk::Walker::new(situation);
    walker.go_through(command);
    let inside = walker.places.inside.take();
    (!inside.is_empty()).then(|| Vec::from_iter(inside).join("\n"))
}

/// What a command takes away, or could take away.
#[derive(Debug, Default)]
pub struct Taken {
    pub losses: Vec<Loss>,
    /// Whether it deletes something else, too, and only running it would tell what.
    pub is_vague: bool,
    /// Where it deletes something, also if nobody would miss that.
    #[cfg(windows)]
    pub cleared: BTreeSet<PathBuf>,
}

pub fn takes(command: &str, situation: &Situation) -> Taken {
    // These are only about the question.
    let automation: &AboutAutomation = &|_, _, _, _| None;
    let work: &AboutWork = &|_, _, _| None;
    let situation = &Situation {
        automation,
        work,
        ..*situation
    };
    let mut walker = walk::Walker::new(situation);
    walker.places.losses.borrow_mut().are_wanted = true;
    walker.go_through(command);
    walker.places.losses.take().into()
}

/// How long to wait for a check. Usually it takes a few milliseconds, but a drive may not answer
/// any more.
const LONGEST_CHECK: Duration = Duration::from_secs(10);

/// Runs a check. If it fails or takes too long, it's better to ask than to run something that nobody
/// has looked at. Fails if it can't even start.
pub fn in_time(
    check: impl FnOnce() -> Option<String> + Send + 'static,
) -> Result<Option<String>, String> {
    let answer = within(LONGEST_CHECK, check)?;
    Ok(answer.unwrap_or_else(|problem| Some(problem.into())))
}

/// Does something on a thread of its own. The inner error says that it has failed or takes too long.
pub fn within<T: Send + 'static>(
    limit: Duration,
    check: impl FnOnce() -> T + Send + 'static,
) -> Result<Result<T, &'static str>, String> {
    let (sender, answer) = mpsc::channel();
    // After a panic, there's nobody left who could send an answer.
    let check = move || drop(sender.send(check()));
    let started = thread::Builder::new().name("check".into()).spawn(check);
    started.map_err(|problem| format!("Sepulkit couldn't check the command: {problem}"))?;
    Ok(answer.recv_timeout(limit).map_err(|problem| match problem {
        RecvTimeoutError::Disconnected => "Sepulkit couldn't check this.",
        RecvTimeoutError::Timeout => "Sepulkit couldn't check this in time.",
    }))
}

/// Whether a file may be changed without asking. The same goes for a command that replaces it, so
/// that it makes no difference which way an agent takes.
pub fn may_change(file: &Path, situation: &Situation) -> bool {
    places::Places::new(situation).may_change(file)
}

/// The same as [`takes`] for a file that gets another content.
pub fn takes_file(file: &Path, situation: &Situation) -> Taken {
    let places = places::Places::new(situation);
    places.losses.borrow_mut().are_wanted = true;
    let is_itself = places::Extent::Itself;
    places.loses(places::Harm::Replaces, "", "", file, is_itself);
    places.losses.take().into()
}

/// A script consists of these.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Pipeline(Vec<Command>),
    /// Several values are those of a list.
    Assign(String, Vec<Word>),
    /// Something with a current folder of its own, such as `(cd x; ls)`.
    Scope(Vec<Step>),
    /// A loop in which a variable has one of the values after the other.
    For(String, Vec<Word>, Vec<Step>),
    /// A loop that goes on for as long as there's something to read.
    While(Vec<Step>),
    /// What's behind a condition. It may run or not.
    Maybe(Vec<Step>),
    /// The same if the last one before it hasn't run.
    Else(Vec<Step>),
    /// What comes behind `cd x &&`. None of it runs if there's no such folder.
    Went(Vec<Step>),
    Function(String, Rc<[Step]>),
    /// Names for the arguments of the current function.
    Parameters(Vec<Parameter>),
    /// Something is missing here, and this says why.
    Unclear(&'static str),
}

impl Step {
    /// Its program, if it's only one.
    fn program(&self) -> &str {
        let command = match self {
            Self::Pipeline(commands) if commands.len() == 1 => &commands[0],
            _ => return "",
        };
        let words = command.words.iter();
        // `command cd x`
        let mut words = words.skip_while(|word| {
            ["command", "builtin"].contains(&word.as_text().unwrap_or_default())
        });
        words.next().and_then(Word::as_text).unwrap_or_default()
    }

    /// Whether it goes to another folder.
    fn goes(&self) -> bool {
        const GOING: &str = "cd chdir sl set-location pushd push-location";
        let program = self.program().to_ascii_lowercase();
        GOING.split(' ').any(|name| name == program)
    }
}

/// Variables that mean something to `sepulkit`, and what a change of them does.
const OWN_VARIABLES: [(&str, &str); 5] = [
    (crate::AGENT_MARK, HIDES),
    (crate::SESSION_MARK, HIDES),
    (
        crate::CALL_MARK,
        "hides from Sepulkit which device has to answer for this",
    ),
    (
        crate::WORK_MARK,
        "hides from Sepulkit which automation has to pay for this",
    ),
    (
        "SEPULKIT_RELEASES",
        "decides where Sepulkit gets its next version from",
    ),
];
const HIDES: &str = "hides from Sepulkit that an agent does this";

const TOO_LONG: &str = "This is too long for Sepulkit to check.";
const NO_END: &str = "A text in this has no end, so Sepulkit can't tell what else would run.";

#[derive(Clone, Debug, PartialEq)]
struct Parameter {
    /// In small letters.
    name: String,
    /// Whether it's only there or not, without a value.
    is_switch: bool,
    default: Option<Word>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Command {
    /// The program and its arguments. Empty if there are only redirections.
    words: Vec<Word>,
    /// Files whose content is replaced by the output.
    outputs: Vec<Word>,
    /// Files that the output is added to.
    additions: Vec<Word>,
    /// Text that's given to it as input.
    input: Option<Word>,
    /// Blocks of code among the arguments, as PowerShell has them, or a structure that something is
    /// piped into.
    blocks: Vec<Vec<Step>>,
    /// Variables that only this command gets: `A=1 make`.
    variables: Vec<(String, Vec<Word>)>,
}

impl Command {
    /// If this is only a structure that nothing is piped into or redirected, returns what's in it.
    fn take_structure(&mut self) -> Option<Vec<Step>> {
        let blocks = mem::take(&mut self.blocks);
        if !blocks.is_empty() && *self == Self::default() {
            return Some(blocks.concat());
        }
        self.blocks = blocks;
        None
    }
}

/// One argument, made of pieces that follow each other without a space.
#[derive(Clone, Debug, Default, PartialEq)]
struct Word {
    pieces: Vec<Piece>,
    /// Bash takes apart what isn't in quotes: `$x` may become several arguments. PowerShell makes
    /// one text of everything that's in double quotes.
    is_quoted: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Piece {
    Text(String),
    /// The user's home folder, written as `~`.
    Home,
    Variable(String),
    /// The variable, or something else if it's empty.
    Default(String, Word),
    /// The same, but the variable also gets that value.
    Assigned(String, Word),
    /// Something else unless the variable is empty.
    Alternative(String, Word),
    /// The variable without a certain end, as in `${file%.txt}`.
    Without(String, String),
    /// One value of a table: `$x.name`.
    Member(String, String),
    /// Several values as one argument: `a, b`.
    List(Vec<Word>),
    /// What commands write, as in `$(...)`.
    Output(Vec<Step>),
    /// A file with that, as in `<(...)`.
    File(Vec<Step>),
    /// Values with names. As `@name`, PowerShell makes parameters of them.
    Table(Vec<(String, Vec<Word>)>),
    /// Only running it would tell. If it's made from something else, that's in here.
    Unknown(Vec<Word>),
}

impl Word {
    fn text(text: impl Into<String>) -> Self {
        Self {
            pieces: vec![Piece::Text(text.into())],
            is_quoted: true,
        }
    }

    /// The text, if it doesn't depend on anything.
    fn as_text(&self) -> Option<&str> {
        match &*self.pieces {
            [Piece::Text(text)] => Some(text),
            [] => Some(""),
            _ => None,
        }
    }

    fn push(&mut self, char: char) {
        if let Some(Piece::Text(text)) = self.pieces.last_mut() {
            text.push(char);
        } else {
            self.pieces.push(Piece::Text(char.into()));
        }
    }
}

/// Something that only runs after something else has worked, and that isn't over yet: where it starts,
/// and what it becomes.
type Open = (usize, fn(Vec<Step>) -> Step);

/// Everything that has started ends here.
fn close(open: &mut Vec<Open>, steps: &mut Vec<Step>) {
    while let Some((start, kind)) = open.pop() {
        // After a typo such as `a && && b`, there can be less than before.
        let inside = steps.split_off(start.min(steps.len()));
        steps.push(kind(inside));
    }
}

/// Goes through a script character by character. Both parsers are built on it.
struct Reader<'a> {
    text: &'a str,
    at: usize,
    /// How many scripts there are around this one. Nobody writes more than a few.
    depth: usize,
    /// Why something isn't in the result.
    problem: Option<&'static str>,
}

const DEEPEST: usize = 30;

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            depth: 0,
            problem: None,
        }
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let next = self.peek()?;
        self.at += next.len_utf8();
        Some(next)
    }

    fn starts_with(&self, text: &str) -> bool {
        self.rest().starts_with(text)
    }

    /// Skips `text` if it comes next.
    fn eat(&mut self, text: &str) -> bool {
        let is_next = self.starts_with(text);
        if is_next {
            self.at += text.len();
        }
        is_next
    }

    fn eat_while(&mut self, matches: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let length = rest.find(|char| !matches(char)).unwrap_or(rest.len());
        self.at += length;
        &rest[..length]
    }

    /// Skips everything up to and including `end`, and returns what was before it.
    fn eat_until(&mut self, end: &str) -> &'a str {
        let rest = self.rest();
        let length = rest.find(end).unwrap_or(rest.len());
        self.at += (length + end.len()).min(rest.len());
        &rest[..length]
    }

    /// Goes to the end. That's better than to go on in a script that nobody understands.
    fn give_up(&mut self) {
        self.at = self.text.len();
        self.problem = Some(TOO_LONG);
    }

    /// Says at the end of a script that something is missing in there.
    fn admit(&self, steps: &mut Vec<Step>) {
        steps.extend(self.problem.map(Step::Unclear));
    }
}

/// Writes a script down in a form that's easy to compare: one command per line, `?` for what's
/// unknown, `>` for files that are replaced, `>>` for those that are added to, `<` for input and
/// `{}` for blocks.
#[cfg(test)]
fn show(steps: &[Step]) -> String {
    let words = |words: &[Word]| words.iter().map(show_word).collect::<Vec<_>>().join(" ");
    let mut lines = Vec::new();
    let inside = |steps: &[Step]| show(steps).replace('\n', "; ");
    for step in steps {
        match step {
            Step::Assign(name, values) => lines.push(format!("{name} = {}", words(values))),
            Step::Scope(inner) => lines.push(format!("({})", inside(inner))),
            Step::For(name, values, body) => {
                lines.push(format!(
                    "for {name} = {} {{{}}}",
                    words(values),
                    inside(body)
                ));
            }
            Step::While(body) => lines.push(format!("while {{{}}}", inside(body))),
            Step::Maybe(body) => lines.push(format!("maybe {{{}}}", inside(body))),
            Step::Else(body) => lines.push(format!("else {{{}}}", inside(body))),
            Step::Function(name, body) => lines.push(format!("{name}() {{{}}}", inside(body))),
            Step::Unclear(why) => lines.push(format!("unclear: {why}")),
            Step::Went(body) => lines.push(format!("went {{{}}}", inside(body))),
            Step::Parameters(parameters) => {
                let parameters = parameters.iter().map(|parameter| {
                    let switch = if parameter.is_switch { "!" } else { "" };
                    let default = parameter.default.as_ref();
                    let default = default.map(|word| format!("={}", show_word(word)));
                    format!("{}{switch}{}", parameter.name, default.unwrap_or_default())
                });
                lines.push(format!(
                    "param {}",
                    parameters.collect::<Vec<_>>().join(" ")
                ));
            }
            Step::Pipeline(commands) => {
                let commands: Vec<String> = commands
                    .iter()
                    .map(|command| {
                        let variables = command.variables.iter();
                        let mut parts: Vec<String> = variables
                            .map(|(name, values)| format!("{name}={}", words(values)))
                            .collect();
                        parts.push(words(&command.words));
                        let outputs = command.outputs.iter();
                        parts.extend(outputs.map(|output| format!("> {}", show_word(output))));
                        let additions = command.additions.iter();
                        parts.extend(additions.map(|file| format!(">> {}", show_word(file))));
                        let input = command.input.iter();
                        parts.extend(input.map(|input| format!("< {}", show_word(input))));
                        let blocks = command.blocks.iter();
                        parts.extend(blocks.map(|block| format!("{{{}}}", inside(block))));
                        parts.retain(|part| !part.is_empty());
                        parts.join(" ").trim().to_owned()
                    })
                    .collect();
                lines.push(commands.join(" | "));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
fn show_word(word: &Word) -> String {
    let inner = |words: &[Word]| words.iter().map(show_word).collect::<Vec<_>>().join(" ");
    let pieces = word.pieces.iter().map(|piece| match piece {
        Piece::Text(text) => text.replace('\n', "\\n"),
        Piece::Home => "{home}".into(),
        Piece::Variable(name) => format!("${name}"),
        Piece::Default(name, default) => format!("${name}:{}", show_word(default)),
        Piece::Assigned(name, default) => format!("${name}:={}", show_word(default)),
        Piece::Alternative(name, word) => format!("${name}:+{}", show_word(word)),
        Piece::Without(name, end) => format!("${name}%{end}"),
        Piece::Member(of, name) => format!("${of}.{name}"),
        Piece::List(words) => format!("({})", inner(words)),
        Piece::Output(steps) => format!("$({})", show(steps).replace('\n', "; ")),
        Piece::File(steps) => format!("<({})", show(steps).replace('\n', "; ")),
        Piece::Table(entries) => {
            let entries = entries.iter();
            let entries = entries.map(|(name, values)| format!("{name}={}", inner(values)));
            format!("@{{{}}}", entries.collect::<Vec<_>>().join("; "))
        }
        Piece::Unknown(from) if from.is_empty() => "?".into(),
        Piece::Unknown(from) => format!("?{{{}}}", inner(from)),
    });
    let text: String = pieces.collect();
    if text.is_empty() { "''".into() } else { text }
}
