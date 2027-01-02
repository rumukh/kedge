//! What the text of a command says about it. That's never certain, because only running it would tell. So this
//! is for what nobody else knows: what to call it, and on systems that don't tell about single programs, which
//! checks were in it and how they have ended.

use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf},
};

use sepulkit_core::time::Timestamp;

use super::{
    Check, Run, check,
    failed::{Script, is_from_outside, script},
    parts, shown,
};
use crate::{
    irreversible::{Language, Pipe, changes_nothing, find_option, inner, name, pipes, words},
    shell::LANGUAGE,
};

/// What a command does to a project, as far as its text says that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    /// What changes something in there, for people: `cargo fmt`, and not `cd web; cargo fmt 2>&1 | tail -3`.
    pub name: String,
    /// It's only a command of Git that gets files from a commit, a stash or a patch, such as `git merge next`.
    pub brings: bool,
    /// Nothing in it changes a file, except for what checks leave behind.
    pub changes_nothing: bool,
    checks: Vec<InText>,
    /// By their names.
    scripts: Vec<(String, Source)>,
    /// Something in it ends other programs.
    ends_others: bool,
    /// See [`most_lines`].
    most_lines: Option<usize>,
    /// See [`cut_after`].
    cut_after: Option<usize>,
}

/// A check that a command names. Maybe it doesn't even run.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InText {
    check: Check,
    /// See [`Pipe::folder`].
    folder: Option<Vec<String>>,
    source: Source,
}

/// How to get the exit code of a check from what the shell says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Nowhere,
    /// If the command has worked, so has this. Otherwise, it can be from others.
    IfAllWorked,
    /// It's the one of the command. Before that, the shell only goes to another folder.
    Same {
        goes: bool,
    },
    /// The shell knows it for each part of the last pipe. But other pipes before that may have as many parts,
    /// and if one of those fails, it's the last one.
    InPipe {
        at: usize,
        of: usize,
        is_only: bool,
        /// Something behind it may not read everything, and then it fails because nobody listens any more.
        may_break: bool,
    },
}

/// What a shell says about the end of a command.
#[derive(Clone, Copy, Debug, Default)]
pub struct End<'a> {
    /// `None` if it was stopped.
    pub code: Option<i32>,
    /// The exit codes of the last pipe, if somebody has [asked](About::wants_pipe) for them.
    pub pipe: &'a [i32],
    /// Whether the shell is in another folder than before.
    pub has_moved: bool,
}

impl Source {
    fn code(self, end: &End) -> Option<i32> {
        let worked = end.code == Some(0);
        match self {
            Self::Nowhere => None,
            Self::IfAllWorked => end.code.filter(|_| worked),
            Self::Same { goes } => end.code.filter(|_| worked || !goes || end.has_moved),
            Self::InPipe {
                at,
                of,
                is_only,
                may_break,
            } => {
                let is_it = end.pipe.len() == of && (is_only || worked);
                let code = end.pipe.get(at).copied().filter(|_| is_it);
                code.filter(|code| *code == 0 || !may_break)
            }
        }
    }
}

impl About {
    /// About a command for the shell that's used here.
    pub fn new(command: &str) -> Self {
        Self::with(command, LANGUAGE)
    }

    fn with(command: &str, language: Language) -> Self {
        let pipes = pipes(command, language);
        let (mut checks, mut limits, mut cuts) = (Vec::new(), Vec::new(), Vec::new());
        let (mut scripts, mut ends_others) = (Vec::new(), false);
        // With whether it's a command of Git.
        let mut changing = Vec::new();
        for pipe in &pipes {
            for (at, line) in pipe.programs.iter().enumerate() {
                if let Some(check) = check(line) {
                    limits.extend(most_lines(pipe, at));
                    cuts.extend(cut_after(pipe, at, false));
                    checks.push(InText {
                        check,
                        folder: pipe.folder.clone(),
                        source: Source::Nowhere,
                    });
                    continue;
                }
                match script(line) {
                    Some(name) => scripts.push((name, Source::Nowhere)),
                    None => ends_others |= self::ends_others(line, pipe.language),
                }
                if has_others(line, pipe.language) {
                    cuts.extend(cut_after(pipe, at, true));
                } else if !is_harmless(line, pipe.language) {
                    cuts.extend(cut_after(pipe, at, false));
                }
                if !is_harmless(line, pipe.language) {
                    changing.push((in_short(line, &[]), brings(line)));
                }
            }
            let files: Vec<&str> = pipe.files.iter().map(String::as_str).collect();
            if files.iter().any(|file| !is_elsewhere(file)) {
                let last = pipe.programs.last().filter(|line| line[0] != "…");
                let last = last.map_or(&[][..], |line| line);
                let program = in_short(last, &[]);
                changing.retain(|(name, _)| *name != program);
                changing.push((in_short(last, &files), false));
            }
        }
        if language == Language::Bash {
            let is_script = |line: &[String]| check(line).is_none() && script(line).is_some();
            let of_checks = simple::sources(command, |line| check(line).is_some());
            let of_scripts = simple::sources(command, is_script);
            // Otherwise, the two don't see the same.
            if let Some(sources) = of_checks.filter(|it| it.len() == checks.len()) {
                let pairs = checks.iter_mut().zip(sources);
                pairs.for_each(|(check, source)| check.source = source);
            }
            if let Some(sources) = of_scripts.filter(|it| it.len() == scripts.len()) {
                let pairs = scripts.iter_mut().zip(sources);
                pairs.for_each(|((_, own), source)| *own = source);
            }
        }
        if checks.is_empty() {
            // If there are some all the same, a script has started them, and nobody knows what it shows.
            limits.push(0);
        }
        changing.dedup();
        let all_bring = changing.iter().all(|(_, brings)| *brings);
        let text = || {
            let mut lines = command.lines().map(str::trim);
            let line = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
            shown(line.unwrap_or_default(), &[])
        };
        let name = match &changing[..] {
            [] => checks.first().map_or_else(text, |it| it.check.name.clone()),
            [(only, _)] => only.clone(),
            [(first, _), (second, _)] => format!("{first}; {second}"),
            [(first, _), ..] => format!("{first}; …"),
        };
        Self {
            name,
            brings: all_bring && !changing.is_empty(),
            changes_nothing: changing.is_empty() && !pipes.is_empty(),
            checks,
            scripts,
            ends_others,
            most_lines: limits.into_iter().min(),
            cut_after: cuts
                .into_iter()
                .min()
                .map(|limit| match hides_some(command) {
                    // Then the output doesn't tell how much it was.
                    true => 0,
                    false => limit,
                }),
        }
    }

    /// Whether this has everything that the checks have printed. With `| tail -5`, they may have said more.
    pub fn shows_all(&self, output: &str) -> bool {
        self.most_lines.is_none_or(|most| lines(output) < most)
    }

    /// Whether somebody may have stopped reading what a program in there has printed. `output` is everything that
    /// the command has printed, if that's known.
    pub(crate) fn was_cut<'a>(&self, output: impl FnOnce() -> Option<Cow<'a, str>>) -> bool {
        let is_reached = |limit| output().is_none_or(|output| lines(&output) >= limit);
        self.cut_after.is_some_and(is_reached)
    }

    /// Whether to ask the shell for the exit code of each part of the last pipe.
    pub fn wants_pipe(&self) -> bool {
        let checks = self.checks.iter().map(|it| it.source);
        let scripts = self.scripts.iter().map(|(_, source)| *source);
        let mut all = checks.chain(scripts);
        all.any(|it| matches!(it, Source::InPipe { .. }))
    }

    /// Whether something in there ends other programs, so that their exit codes say nothing.
    pub(crate) fn ends_others(&self) -> bool {
        self.ends_others
    }

    /// What to call the checks that it names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.checks.iter().map(|it| &*it.check.name)
    }

    /// The checks that it names. All of them may have run at any time while the command did.
    pub fn runs(
        &self,
        end: &End,
        folder: Option<&Path>,
        begun: Timestamp,
        ended: Timestamp,
    ) -> Vec<Run> {
        let checks = self.checks.iter().map(|it| {
            let code = it.source.code(end);
            let steps = it.folder.as_ref().zip(folder);
            let place = steps.map(|(steps, folder)| {
                let path = steps.iter().fold(folder.to_owned(), |at, to| at.join(to));
                without_dots(&path).to_string_lossy().into_owned()
            });
            let is_only = self.checks.len() == 1 && it.source == Source::Same { goes: false };
            Run {
                name: it.check.name.clone(),
                is_test: it.check.is_test,
                // If nobody knows where it has run, it doesn't say anything about the project.
                code: code.filter(|_| place.is_some()),
                folder: place,
                begun,
                ended,
                was_stopped: is_only && end.code.is_none(),
                tests: None,
            }
        });
        checks.collect()
    }

    /// The scripts that it names.
    pub(crate) fn scripts(&self, end: &End) -> Vec<Script> {
        let counts = |code: &i32| !self.ends_others && !is_from_outside(*code);
        let scripts = self.scripts.iter().map(|(name, source)| Script {
            name: name.clone(),
            code: source.code(end).filter(counts),
        });
        scripts.collect()
    }
}

/// Whether a program ends others, such as `taskkill` or `npx kill-port`.
fn ends_others(line: &[String], language: Language) -> bool {
    const ENDING: [&str; 5] = ["kill", "pkill", "killall", "taskkill", "fkill"];
    let (program, arguments) = (&line[0], &line[1..]);
    let name = name(program, language);
    match inner(&name, arguments) {
        Some(next) if !next.is_empty() => ends_others(&next, language),
        _ => parts(&name).iter().any(|part| ENDING.contains(part)),
    }
}

/// The same place, without any `..` in it.
fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(plain.pop()),
            part => plain.push(part),
        }
    }
    plain
}

/// Whether a command throws away some of its output, other than errors.
fn hides_some(command: &str) -> bool {
    let command = command.to_lowercase();
    command.match_indices('>').any(|(at, _)| {
        let to = command[at + 1..].trim_start_matches(['>', ' ']);
        let is_nowhere = ["$null", "/dev/null", "nul"]
            .iter()
            .any(|it| to.starts_with(it));
        is_nowhere && !command[..at].ends_with('2')
    })
}

/// Empty lines at its end may be gone already, so these are as many as there may have been.
fn lines(output: &str) -> usize {
    const EMPTY: usize = 3;
    output.lines().count() + EMPTY
}

/// How much of its input a program reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reads {
    All,
    /// It ends as soon as it has seen enough.
    Enough,
    Unknown,
}

fn reads(line: &[String], language: Language) -> Reads {
    const ALL: &str = "tail cat tac tee grep egrep fgrep rg findstr sort uniq wc nl sed awk cut tr column fold rev";
    /// PowerShell's own programs for that begin with one of these.
    const VERBS: &str = "out where foreach select sort group measure tee format set add write convertfrom \
         convertto compare export";
    let (name, arguments) = (name(&line[0], language), &line[1..]);
    let has = |option| find_option(arguments, option).is_some();
    let may_end = match &*name {
        "head" => true,
        // Everybody may shorten these: `-f 5`.
        "select-object" => arguments.iter().any(|it| {
            let it = it.to_lowercase();
            it.len() > 1 && "-first".starts_with(&it) || it.len() > 3 && "-index".starts_with(&it)
        }),
        "grep" | "egrep" | "fgrep" | "rg" => {
            let options = ["-q", "--quiet", "--silent", "-m", "--max-count", "-l", "-L"];
            options.into_iter().any(has)
        }
        "sed" | "awk" => arguments
            .iter()
            .any(|it| it.contains(['q', 'Q']) || it.contains("exit")),
        _ => false,
    };
    let is_cmdlet = || {
        let verb = name.split_once('-').map(|(verb, _)| verb);
        language == Language::PowerShell
            && verb.is_some_and(|verb| VERBS.split(' ').any(|it| it == verb))
    };
    match may_end {
        true => Reads::Enough,
        false if ALL.split(' ').any(|it| it == name) || is_cmdlet() => Reads::All,
        false => Reads::Unknown,
    }
}

/// Whether there can be other programs in this one that aren't a part of its pipe: `& { a; b }` or `(a)`.
fn has_others(line: &[String], language: Language) -> bool {
    line.iter().any(|it| it.contains('…'))
        || ["&", ".", "foreach-object", "invoke-command"].contains(&&*name(&line[0], language))
}

/// After how many lines somebody behind this program in its pipe stops reading. Then PowerShell ends the program, or
/// it only closes its output, as bash does and PowerShell since version 7.7. So it fails when it writes the next time,
/// and its exit code says nothing. `None` if everybody reads all of it, and 0 if nobody knows. `only_known`: whoever
/// isn't known may just as well read all of it.
fn cut_after(pipe: &Pipe, at: usize, only_known: bool) -> Option<usize> {
    let behind = pipe.programs.iter().enumerate().skip(at + 1);
    let limits = behind.filter_map(|(at, line)| match reads(line, pipe.language) {
        Reads::All => None,
        Reads::Unknown => (!only_known).then_some(0),
        // If others choose from that, or if nobody sees it, the output doesn't tell how much it was.
        Reads::Enough if !pipe.is_shown || most_lines(pipe, at).is_some() => Some(0),
        Reads::Enough => Some(limit(line, pipe.language).unwrap_or(0)),
    });
    limits.min()
}

/// How many lines get through everything that comes behind this program in its pipe. `None` is all of them. With 0,
/// nobody knows, because something in there chooses, or because nobody sees them.
fn most_lines(pipe: &Pipe, at: usize) -> Option<usize> {
    let passes = |line: &Vec<String>| match &*name(&line[0], pipe.language) {
        "cat" | "tee" | "tee-object" | "out-string" | "out-host" | "out-default" => None,
        _ => Some(limit(line, pipe.language).unwrap_or(0)),
    };
    let goes_away = !pipe.is_shown || !pipe.files.is_empty();
    let behind = pipe.programs[at + 1..].iter().filter_map(passes);
    behind.chain(goes_away.then_some(0)).min()
}

/// How many lines a program lets through that only counts them.
fn limit(line: &[String], language: Language) -> Option<usize> {
    const WRITTEN: &[&str] = &["-n", "--lines", "-last", "-first"];
    if !["tail", "head", "select-object"].contains(&&*name(&line[0], language)) {
        return None;
    }
    let number = match &line[1..] {
        [both] => both
            .strip_prefix("--lines=")
            .or(both.strip_prefix("-n"))
            .or(both.strip_prefix('-'))?,
        [option, number] if WRITTEN.contains(&&*option.to_lowercase()) => number,
        _ => return None,
    };
    let is_number = number.bytes().all(|byte| byte.is_ascii_digit());
    number.parse().ok().filter(|_| is_number)
}

/// Whether it's a command of Git that gets files from a commit, a stash or a patch.
fn brings(line: &[String]) -> bool {
    const BRINGING: &str =
        "merge pull rebase checkout switch reset restore stash cherry-pick revert am apply";
    let (program, arguments) = (&line[0], &line[1..]);
    name(program, Language::Bash) == "git"
        && words("git", arguments)
            .first()
            .is_some_and(|verb| BRINGING.split(' ').any(|it| it == *verb))
}

fn is_harmless(line: &[String], language: Language) -> bool {
    /// They only do something to the shell, or to what comes out of others.
    const PARTS: &str = "export unset set source . alias trap shift read local declare typeset eval \
         set-variable set-alias import-module add-member add-type new-object convertfrom-json convertto-json \
         write-error write-warning write-verbose write-progress out-string out-default format-table \
         format-list format-wide group-object get-random get-member get-random start-transcript \
         pop-location popd chcp nproc";
    let (program, arguments) = (&line[0], &line[1..]);
    let name = name(program, language);
    if let Some(next) = inner(&name, arguments).filter(|next| !next.is_empty()) {
        return is_harmless(&next, language);
    }
    let has = |options: &[&str]| arguments.iter().any(|it| options.contains(&&**it));
    match &*name {
        // Others can have hooks for that, and those like to format the code.
        "git" if words("git", arguments).first() == Some(&"commit") => return false,
        // What another agent does because of it isn't its own work.
        "sepulkit" => {
            return match words("sepulkit", arguments).first().copied() {
                Some("saved" | "handover") => false,
                Some("changes") => {
                    let mut all = arguments.iter();
                    !all.any(|it| it.starts_with("--undo") || it.starts_with("--redo"))
                }
                _ => true,
            };
        }
        "find" if has(&["-delete", "-exec", "-execdir", "-ok"]) => return false,
        "fd" if has(&["-x", "-X", "--exec", "--exec-batch"]) => return false,
        "sort" if has(&["-o"]) => return false,
        _ => {}
    }
    // A value or an assignment.
    let is_value = program.starts_with(['$', '…', '@']) || program.contains('=');
    changes_nothing(&name, arguments)
        || only_calculates(&name)
        || is_value && arguments.is_empty()
        || PARTS.split_whitespace().any(|it| it == name)
        || matches!(arguments, [only] if only == "--version" || only == "--help")
}

/// Methods in PowerShell, such as `.replace` and `[regex]::replace`. Most of them only work with values.
fn only_calculates(name: &str) -> bool {
    const CHANGING: &str = "save write append delete remove move copy create set [io.file";
    let is_method = match name.as_bytes() {
        [b'[', ..] => name.contains("]::"),
        [b'.', rest @ ..] => !rest.is_empty() && !name.contains(['/', '\\']),
        _ => false,
    };
    is_method && !CHANGING.split(' ').any(|it| name.contains(it))
}

/// Whether the output goes to a folder for temporary files. Those of the project are never in there.
fn is_elsewhere(file: &str) -> bool {
    const PLACES: [&str; 6] = [
        "/tmp/",
        "/var/tmp/",
        "$tmpdir",
        "$env:temp",
        "$env:tmp",
        "$tmp",
    ];
    let path = file.trim_start_matches(['>', ' ']).to_lowercase();
    PLACES.iter().any(|place| path.starts_with(place))
}

/// Without its folder, and not too long.
fn in_short(line: &[String], more: &[&str]) -> String {
    const LONGEST: usize = 60;
    let program = line.first().map(|it| crate::irreversible::shown(it));
    let mut arguments = line.get(1..).unwrap_or_default();
    // Agents often say who they are first, as in `git -c user.name=Me commit`.
    while program == Some("git")
        && let [option, rest @ ..] = arguments
    {
        arguments = match (&**option, rest) {
            ("-c", [_, rest @ ..]) | ("--no-pager" | "-P", rest) => rest,
            _ => break,
        };
    }
    let arguments = arguments.iter().map(String::as_str);
    let all: Vec<&str> = program.into_iter().chain(arguments).collect();
    let end = more.join(" ");
    let name = super::cut(&super::in_one_line(&all.join(" ")), LONGEST);
    let name = [name, super::cut(&super::in_one_line(&end), LONGEST)];
    name.join(" ").trim().to_owned()
}

/// Commands for bash that have no structure. Most are like that, and only there it's clear what an exit code
/// belongs to.
mod simple {
    use super::{Language, Reads, Source, name, reads};
    use crate::shell::meaning::bash_word;

    /// Programs that are joined by `|`.
    struct Item {
        /// Whether it only runs if the one before it has worked.
        is_next: bool,
        /// The same if that one has failed.
        is_fallback: bool,
        programs: Vec<Vec<String>>,
    }

    #[derive(Debug, PartialEq)]
    enum Token {
        Word(String),
        Pipe,
        And,
        Or,
        /// `;` or the end of a line.
        Then,
    }

    /// For each program in there that's `wanted`, in the order of the text. `None` if there's anything in it that
    /// isn't simple.
    pub fn sources(command: &str, wanted: impl Fn(&[String]) -> bool) -> Option<Vec<Source>> {
        let items = items(command)?;
        let last = items.len().checked_sub(1)?;
        // The chain of `&&` at the end. `a && b || c` isn't one.
        let first = items.iter().rposition(|it| !it.is_next)?;
        let first = if items[first].is_fallback {
            items.len()
        } else {
            first
        };
        let is = |item: &Item, program| match &item.programs[..] {
            [line] => name(&line[0], Language::Bash) == program,
            _ => false,
        };
        // Nothing of what follows that runs.
        if items[..last].iter().any(|item| is(item, "exit")) {
            return None;
        }
        let before = items.get(first..last).unwrap_or_default();
        let only_goes = before.iter().all(|item| is(item, "cd"));
        let mut sources = Vec::new();
        for (at, item) in items.iter().enumerate() {
            let of = item.programs.len();
            for (place, line) in item.programs.iter().enumerate() {
                if !wanted(line) {
                    continue;
                }
                sources.push(match at {
                    _ if at < first => Source::Nowhere,
                    _ if at == last && of > 1 => Source::InPipe {
                        at: place,
                        of,
                        is_only: before.iter().all(|it| it.programs.len() != of),
                        may_break: item.programs[place + 1..]
                            .iter()
                            .any(|it| reads(it, Language::Bash) != Reads::All),
                    },
                    _ if at == last && only_goes => Source::Same {
                        goes: !before.is_empty(),
                    },
                    // In a pipe, the last one decides.
                    _ if place + 1 == of => Source::IfAllWorked,
                    _ => Source::Nowhere,
                });
            }
        }
        Some(sources)
    }

    fn items(text: &str) -> Option<Vec<Item>> {
        /// Some of these change what all others mean.
        const STRUCTURES: &str = "if for while until case select function time ! [[ coproc set exec eval trap \
             shopt source . alias return";
        let mut items: Vec<Item> = Vec::new();
        let mut programs: Vec<Vec<String>> = Vec::new();
        let (mut line, mut before) = (Vec::<String>::new(), Token::Then);
        for token in tokens(text)?.into_iter().chain([Token::Then]) {
            let end = match token {
                Token::Word(word) => {
                    // `A=1 make`
                    if line.iter().all(|word| is_assignment(word)) {
                        line.clear();
                    }
                    let is_first = line.is_empty();
                    if is_first && STRUCTURES.split_whitespace().any(|it| it == word) {
                        return None;
                    }
                    line.push(word);
                    continue;
                }
                end => end,
            };
            if line.is_empty() {
                // An empty line, or `;` at the end of one.
                if end == Token::Then && before == Token::Then && programs.is_empty() {
                    continue;
                }
                return None;
            }
            programs.push(std::mem::take(&mut line));
            if end == Token::Pipe {
                continue;
            }
            items.push(Item {
                is_next: before == Token::And,
                is_fallback: before == Token::Or,
                programs: std::mem::take(&mut programs),
            });
            before = end;
        }
        Some(items)
    }

    fn is_assignment(word: &str) -> bool {
        let is_name = |name: &str| {
            let is_part = |char: char| char.is_ascii_alphanumeric() || char == '_';
            name.chars().all(is_part) && !name.starts_with(|char: char| char.is_ascii_digit())
        };
        word.split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && is_name(name))
    }

    fn tokens(text: &str) -> Option<Vec<Token>> {
        let mut tokens = Vec::new();
        let mut rest = text;
        loop {
            rest = rest.trim_start_matches([' ', '\t']);
            if let Some(after) = rest.strip_prefix("\\\n") {
                rest = after;
            } else if rest.is_empty() {
                return Some(tokens);
            } else if rest.starts_with('#') {
                rest = rest.find('\n').map_or("", |end| &rest[end..]);
            } else if let Some((token, after)) = sign(rest) {
                // `a &&` goes on in the next line.
                rest = match token {
                    Token::Then => after,
                    _ => after.trim_start(),
                };
                tokens.push(token);
            } else if let Some(after) = redirection(rest) {
                rest = after;
            } else {
                let (word, after) = bash_word(rest)?;
                let is_empty = after.len() == rest.len();
                let ends = |char| matches!(char, ' ' | '\t' | '|' | ';' | '\n');
                // Anything else has a meaning that isn't simple, such as `&` and `(`.
                let goes_on =
                    after.is_empty() || after.starts_with(ends) || after.starts_with("&&");
                if is_empty || !goes_on {
                    return None;
                }
                tokens.push(Token::Word(word));
                rest = after;
            }
        }
    }

    fn sign(text: &str) -> Option<(Token, &str)> {
        // Each Mac comes with a bash from 2007 that doesn't know this one. It runs nothing of the whole command then.
        if cfg!(target_os = "macos") && text.starts_with("|&") {
            return None;
        }
        let signs = [
            ("&&", Token::And),
            ("||", Token::Or),
            ("|&", Token::Pipe),
            ("|", Token::Pipe),
            (";", Token::Then),
            ("\n", Token::Then),
        ];
        let mut signs = signs.into_iter();
        signs.find_map(|(sign, token)| Some((token, text.strip_prefix(sign)?)))
    }

    /// The only ones that can't fail.
    fn redirection(text: &str) -> Option<&str> {
        let known = [
            "2>&1",
            "2>/dev/null",
            ">/dev/null",
            "1>/dev/null",
            "&>/dev/null",
            "> /dev/null",
        ];
        let after = known.iter().find_map(|it| text.strip_prefix(it))?;
        let ends = |char| matches!(char, ' ' | '\t' | '\n' | '|' | '&' | ';');
        (after.is_empty() || after.starts_with(ends)).then_some(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Its name, with `<` if Git brings something, and `=` if nothing changes.
    fn show(command: &str, language: Language) -> String {
        let about = About::with(command, language);
        let brings = if about.brings { "<" } else { "" };
        let nothing = if about.changes_nothing { "=" } else { "" };
        format!("{brings}{nothing}{}", about.name)
    }

    #[test]
    fn a_command_is_called_by_what_changes_something() {
        for (command, expected) in [
            ("cargo fmt", "cargo fmt"),
            (
                "cd web && cargo fmt --all 2>&1 | tail -3; echo done",
                "cargo fmt --all",
            ),
            ("cargo fmt; cargo test", "cargo fmt"),
            ("cargo test 2>&1 | tail -40", "=cargo test"),
            ("cd x; cargo clippy && cargo test", "=cargo clippy"),
            (
                "# Look at it\n\nrg -n foo src | head",
                "=rg -n foo src | head",
            ),
            ("git merge next", "<git merge next"),
            (
                "git stash; cargo test; git stash pop",
                "<git stash; git stash pop",
            ),
            (
                "git -C web checkout -- a.rs && git status",
                "<git -C web checkout -- a.rs",
            ),
            ("git merge next && cargo fmt", "git merge next; cargo fmt"),
            (
                "git -c user.name=T -c user.email=t@example.com --no-pager merge -q other",
                "<git merge -q other",
            ),
            ("git add -A && git commit -m 'a\nb'", "git commit -m a b"),
            (
                "sed -i 's/a/b/' src/a.rs src/b.rs",
                "sed -i s/a/b/ src/a.rs src/b.rs",
            ),
            ("sed -n '1,5p' a | grep b", "sed -n 1,5p a"),
            (
                "cat > src/a.rs <<'EOF'\nfn a() {}\nEOF\ncargo test",
                "cat > src/a.rs",
            ),
            ("python3 - <<'EOF'\nprint(1)\nEOF", "python3 -"),
            (
                "cargo test > /tmp/out.txt 2>&1; tail /tmp/out.txt",
                "=cargo test",
            ),
            ("cargo test > out.txt 2>&1", "cargo test > out.txt"),
            ("a; b; c", "a; …"),
            ("a; a; b", "a; b"),
            (
                "find . -name '*.orig' -delete",
                "find . -name *.orig -delete",
            ),
            ("find . -name '*.orig'", "=find . -name '*.orig'"),
            ("sepulkit changes --diff", "=sepulkit changes --diff"),
            (
                "sepulkit changes --undo a.txt",
                "sepulkit changes --undo a.txt",
            ),
            ("sepulkit prompt Parser go", "=sepulkit prompt Parser go"),
            ("rg -l a | xargs sed -i s/a/b/", "xargs sed -i s/a/b/"),
            ("/usr/bin/env python x.py", "env python x.py"),
            ("timeout 5 cat a", "=timeout 5 cat a"),
            (
                "for f in *.md; do npx prettier --write $f; done",
                "npx prettier --write $f",
            ),
            ("FOO=1 ./build.sh", "build.sh"),
            ("export A=1; x=$(date)", "=export A=1; x=$(date)"),
            ("bash -c 'cargo fmt && echo done'", "cargo fmt"),
            ("echo `date`", "=echo 'date'"),
            ("", ""),
        ] {
            assert_eq!(show(command, Language::Bash), expected, "{command}");
        }
        for (command, expected) in [
            ("cargo test 2>&1 | Select-Object -Last 40", "=cargo test"),
            (
                "$p = 'a.txt'; $t = Get-Content $p -Raw; $t = $t.Replace('a', 'b'); Set-Content $p $t",
                "Set-Content $p $t",
            ),
            (
                "Get-ChildItem src | Where-Object { $_.Length -gt 5 }",
                "=Get-ChildItem src | Where-Object { $_.Length -gt 5 }",
            ),
            ("@'\nprint(1)\n'@ | python -", "python -"),
            (
                "git merge next; if ($LASTEXITCODE) { exit 1 }",
                "<git merge next",
            ),
            ("$env:A = 1; cargo build; $?", "=cargo build"),
            ("Remove-Item a.txt", "Remove-Item a.txt"),
            ("npm ci; npm test", "npm ci"),
            (
                "[IO.File]::WriteAllText('a', 'b')",
                "[IO.File]::WriteAllText a b",
            ),
            (
                "Start-Sleep 5; Get-Process | Select-Object -First 3",
                "=Start-Sleep 5; Get-Process | Select-Object -First 3",
            ),
        ] {
            assert_eq!(show(command, Language::PowerShell), expected, "{command}");
        }
    }

    /// 12 lines are what `cargo test` prints for a small library.
    #[test]
    fn tests_only_count_if_nobody_has_cut_the_output() {
        let output = "a\n".repeat(12);
        let shown = |command: &str, language| About::with(command, language).shows_all(&output);
        for (command, expected) in [
            ("cargo test", true),
            ("cargo test 2>&1 | tee log.txt", true),
            ("cargo test 2>/dev/null", true),
            ("cargo test 2>&1 | tail -40", true),
            ("cargo test 2>&1 | tail -n 40", true),
            ("cargo test 2>&1 | head -n40", true),
            ("git log | tail -3; cargo test", true),
            ("cargo test 2>&1 | tail -5", false),
            ("cargo test 2>&1 | tail -13", false),
            ("cargo test 2>&1 | tail", false),
            ("cargo test 2>&1 | tail -n +40", false),
            ("cargo test 2>&1 | grep result", false),
            ("cargo test 2>&1 | tail -40 | grep result", false),
            ("cargo test > log.txt 2>&1; tail -5 log.txt", false),
            ("x=$(cargo test); echo \"$x\" | tail -5", false),
            ("./ci.sh", false),
        ] {
            assert_eq!(shown(command, Language::Bash), expected, "{command}");
        }
        for (command, expected) in [
            ("cargo test 2>&1 | Select-Object -Last 40", true),
            ("cargo test 2>&1 | select -First 40 | Out-String", true),
            ("cargo test 2>&1 | Select-Object -Last 5", false),
            ("cargo test 2>&1 | Select-Object -Skip 5", false),
            ("cargo test 2>&1 | Select-String result", false),
            ("cargo test *> log.txt; Get-Content log.txt -Tail 5", false),
            ("$x = cargo test 2>&1; $x | Select-Object -Last 5", false),
        ] {
            assert_eq!(shown(command, Language::PowerShell), expected, "{command}");
        }
    }

    /// 12 lines of output. If somebody stops after 40, a program has printed all it wanted to.
    #[test]
    fn whoever_stops_reading_ends_a_program() {
        let output = "a\n".repeat(12);
        let was_cut = |command, language| {
            let about = About::with(command, language);
            assert_eq!(about.was_cut(|| None), about.cut_after.is_some());
            about.was_cut(|| Some(Cow::Borrowed(&output)))
        };
        for (command, expected) in [
            ("pytest", false),
            ("pytest 2>&1 | Select-Object -Last 5", false),
            ("pytest | Select-String FAILED | Tee-Object a.txt", false),
            ("pytest | rg FAILED", false),
            ("git diff | Select-Object -First 5; pytest", false),
            ("@'\n1\n'@ | python -", false),
            ("pytest | Select-Object -First 40", false),
            ("pytest 2>$null | select -First 40 | Out-String", false),
            ("pytest | Select-Object -First 5", true),
            ("pytest | Select-Object -First 13", true),
            ("pytest | select -f 40", true),
            ("pytest | Select-Object -First 40 Name", true),
            ("pytest | Select-Object -Index 3", true),
            ("python x.py | head -5", true),
            ("./build.ps1 | Select-Object -First 5", true),
            ("& { pytest; ruff check } | Select-Object -First 5", true),
            ("(pytest) | Select-Object -First 5", true),
            ("1..3 | % { pytest } | Select-Object -First 5", true),
            ("pytest | rg -m 1 FAILED", true),
            ("pytest | python count.py", true),
            // The output says nothing about how much it was.
            ("$x = pytest | Select-Object -First 40", true),
            ("pytest | Select-Object -First 40 > $null", true),
            ("pytest | Select-Object -First 40 | Select-String a", true),
            ("pytest | Select-Object -First 40 | Set-Content a", true),
        ] {
            assert_eq!(
                was_cut(command, Language::PowerShell),
                expected,
                "{command}"
            );
        }
    }

    #[cfg(unix)]
    /// The checks of a command for bash, with `0` or another exit code if that's certain, and with their folder
    /// if it's another one.
    fn runs(command: &str, code: Option<i32>, pipe: &[i32], has_moved: bool) -> Vec<String> {
        let about = About::with(command, Language::Bash);
        let end = End {
            code,
            pipe,
            has_moved,
        };
        let folder = Path::new("/p");
        let runs = about.runs(&end, Some(folder), Timestamp(1), Timestamp(2));
        let show = |run: Run| {
            let code = match run.code {
                Some(code) => code.to_string(),
                None if run.was_stopped => "stopped".into(),
                None => "?".into(),
            };
            let place = match run.folder.as_deref() {
                Some("/p") => String::new(),
                Some(place) => format!(" in {place}"),
                None => " somewhere".into(),
            };
            format!("{}: {code}{place}", run.name)
        };
        runs.into_iter().map(show).collect()
    }

    #[cfg(unix)]
    #[test]
    fn exit_codes_only_count_if_they_surely_belong_to_a_check() {
        for (command, code, pipe, expected) in [
            ("cargo test", 101, &[][..], &["cargo test: 101"][..]),
            ("A=1 cargo test 2>&1", 0, &[], &["cargo test: 0"]),
            ("A=1; cargo test", 5, &[], &["cargo test: 5"]),
            ("# First\ncargo test # all", 101, &[], &["cargo test: 101"]),
            ("cargo fmt && cargo test", 0, &[], &["cargo test: 0"]),
            ("cargo fmt && cargo test", 101, &[], &["cargo test: ?"]),
            (
                "cargo clippy && cargo test",
                0,
                &[],
                &["cargo clippy: 0", "cargo test: 0"],
            ),
            ("cargo test; echo done", 0, &[], &["cargo test: ?"]),
            ("cargo test && echo done", 0, &[], &["cargo test: 0"]),
            ("cargo test || echo failed", 0, &[], &["cargo test: ?"]),
            (
                "cargo test\ncargo clippy",
                1,
                &[],
                &["cargo test: ?", "cargo clippy: 1"],
            ),
            ("cargo test | tail -5", 0, &[101, 0], &["cargo test: 101"]),
            ("cargo test | tail -5", 0, &[0, 0], &["cargo test: 0"]),
            ("cargo test | tail -5", 0, &[], &["cargo test: ?"]),
            ("cargo test | head -5", 0, &[101, 0], &["cargo test: ?"]),
            ("cargo test | head -5", 0, &[0, 0], &["cargo test: 0"]),
            ("cargo test | true", 0, &[141, 0], &["cargo test: ?"]),
            ("cargo test | grep -iq a", 0, &[101, 0], &["cargo test: ?"]),
            (
                "cargo test | grep -v a | tail",
                0,
                &[101, 0, 0],
                &["cargo test: 101"],
            ),
            (
                "cargo test | tail -5; echo done",
                0,
                &[],
                &["cargo test: ?"],
            ),
            // If the first pipe has failed, it's the last one that has run.
            ("a | b && cargo test | tail", 1, &[0, 1], &["cargo test: ?"]),
            (
                "a | b && cargo test | tail",
                0,
                &[101, 0],
                &["cargo test: 101"],
            ),
            ("a && cargo test | tail", 0, &[101, 0], &["cargo test: 101"]),
            ("a && cargo test | tail", 1, &[1], &["cargo test: ?"]),
            ("a && exit && cargo test", 0, &[], &["cargo test: ?"]),
            ("cargo test && exit", 0, &[], &["cargo test: 0"]),
            ("! cargo test", 0, &[], &["cargo test: ?"]),
            ("set +e; cargo test", 0, &[], &["cargo test: ?"]),
            ("if cargo test; then a; fi", 0, &[], &["cargo test: ?"]),
            ("(cargo test)", 0, &[], &["cargo test: ?"]),
            ("cargo test &", 0, &[], &["cargo test: ?"]),
            ("x=$(cargo test)", 0, &[], &["cargo test: ?"]),
            ("cargo test > out.txt", 1, &[], &["cargo test: ?"]),
            (
                "for x in a; do cargo test; done",
                0,
                &[],
                &["cargo test: ?"],
            ),
            ("eval 'cargo test'", 0, &[], &[]),
        ] {
            let found = runs(command, Some(code), pipe, false);
            assert_eq!(found, expected, "{command}");
        }
        assert_eq!(
            runs("cargo test", None, &[], false),
            ["cargo test: stopped"]
        );
        assert_eq!(
            runs("cargo test | tail", None, &[], false),
            ["cargo test: ?"]
        );
        // If it couldn't go there, it's the exit code of `cd`.
        for (command, code, has_moved, expected) in [
            ("cd web && npm test", 1, true, "npm test: 1 in /p/web"),
            ("cd web && npm test", 1, false, "npm test: ? in /p/web"),
            ("cd web && npm test", 0, true, "npm test: 0 in /p/web"),
            ("cd ../q && npm test", 0, true, "npm test: 0 in /q"),
            ("cd web; npm test", 1, true, "npm test: 1 in /p/web"),
            ("cd \"$x\"; npm test", 0, true, "npm test: ? somewhere"),
            ("(cd web && npm test)", 0, false, "npm test: ? in /p/web"),
        ] {
            let found = runs(command, Some(code), &[], has_moved);
            assert_eq!(found, [expected], "{command}");
        }
    }

    #[test]
    fn the_exit_code_of_a_script_is_known_like_that_of_a_check() {
        for (command, pipe, expected) in [
            ("python3 x.py 2>&1 | tail -5", &[1, 0][..], "python x.py: 1"),
            ("cd web && node a.js | grep -v b", &[1, 0], "node a.js: 1"),
            ("pytest | python -c a | cat", &[1, 2, 0], "python -c: 2"),
            ("node a.js | cat", &[0, 0], "node a.js: 0"),
            ("python x.py; ls", &[], "python x.py: ?"),
            ("python x.py | head -5", &[1, 0], "python x.py: ?"),
            ("python - <<'EOF' | cat\n1/0\nEOF", &[1, 0], "python -: ?"),
            ("timeout 5 node a.js | cat", &[124, 0], "node a.js: ?"),
            ("pkill b; node a.js | cat", &[1, 0], "node a.js: ?"),
            (
                "cat skills.py; python skills.py | cat",
                &[1, 0],
                "python skills.py: 1",
            ),
        ] {
            let end = End {
                code: Some(0),
                pipe,
                has_moved: false,
            };
            let about = About::with(command, Language::Bash);
            let show = |it: Script| match it.code {
                Some(code) => format!("{}: {code}", it.name),
                None => format!("{}: ?", it.name),
            };
            let found: Vec<_> = about.scripts(&end).into_iter().map(show).collect();
            assert_eq!(found, [expected], "{command}");
        }
        for (command, language) in [
            ("rg a | cat", Language::Bash),
            ("python -m pip show a | cat", Language::Bash),
        ] {
            assert!(About::with(command, language).scripts.is_empty());
        }
        let ends_others = |command| About::with(command, Language::PowerShell).ends_others;
        assert!(ends_others("node a.js; taskkill /F /IM node.exe"));
        assert!(ends_others("npx -y kill-port 80"));
        assert!(!ends_others("python skills.py; Get-Content skills.json"));
    }

    #[test]
    fn the_shell_is_only_asked_if_it_knows_more() {
        let asks = |command| About::with(command, Language::Bash).wants_pipe();
        assert!(asks("cargo test 2>&1 | tail -5"));
        assert!(asks("cd web && npm test | cat"));
        assert!(asks("python x.py | cat"));
        for command in [
            "cargo test",
            "ls | tail",
            "cargo test | tail; echo a",
            "cargo test | tail \\",
            "cargo test | tail &&",
            "cargo test | tail <<EOF\nEOF",
            "{ cargo test | tail; }",
        ] {
            assert!(!asks(command), "{command}");
        }
    }
}
