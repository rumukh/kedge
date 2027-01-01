//! What it means that a program has ended with 1, if that's no failure. `grep` does that if it has
//! found nothing, and `diff` if there are differences.

use crate::irreversible::{Language, find_option, shown, words};

/// The meaning in a few words, for models and people. `None` if it's a failure, or if that isn't
/// certain: a failure too many is better than one that nobody notices.
///
/// The program itself must have ended with 1, and not the shell. `output` is what the command has
/// printed, including errors.
pub fn of_one(command: &str, language: Language, output: &str) -> Option<&'static str> {
    const NOTHING: &str = "nothing found";
    const DIFFERENCES: &str = "differences found";

    let command = Command::read(command, language)?;
    let (program, arguments) = command.words.split_first()?;
    let mut program = shown(program).to_owned();
    if language == Language::PowerShell {
        program.make_ascii_lowercase();
    }
    // If there's something to read, that says more. It may be a warning, or a list of the files that
    // don't have what `grep -L` looks for. `Out-String` makes an empty line of nothing.
    let is_silent = output.trim().is_empty();
    match &*program {
        "rg" | "grep" | "egrep" | "fgrep" if is_silent => Some(NOTHING),
        // It also ends with 1 if there's no such file.
        "findstr" if is_silent && !command.hides_errors => Some(NOTHING),
        "diff" | "cmp" if !command.is_piped => Some(DIFFERENCES),
        "git" => match *words("git", arguments).first()? {
            "grep" if is_silent => Some(NOTHING),
            "diff" if !command.is_piped => {
                // Without one of these, it only ends with 1 if something is wrong. But that can also
                // happen with them.
                let asks = |option| find_option(arguments, option).is_some();
                let is_asked = asks("--exit-code") || asks("--quiet");
                let is_certain = is_silent && !command.hides_errors || output.starts_with("diff ");
                (is_asked && is_certain).then_some(DIFFERENCES)
            }
            _ => None,
        },
        _ => None,
    }
}

/// What only cuts or sorts the output of a program in PowerShell. None of them has an exit code, so the
/// one of the program stays.
const FILTERS: [&str; 5] = [
    "select-object",
    "select",
    "sort-object",
    "sort",
    "out-string",
];

/// A single program with its arguments.
#[derive(Debug, Default, PartialEq)]
struct Command {
    /// As the program gets them, except for variables: only running it would tell what's in them.
    words: Vec<String>,
    /// What the program complains about may not be in the output.
    hides_errors: bool,
    /// Its errors go where its output goes.
    mixes_errors: bool,
    /// Its output goes through [`FILTERS`].
    is_piped: bool,
}

impl Command {
    /// Returns `None` for everything else, such as several commands or another pipe, and also if it's
    /// written in such a rare way that this can't be sure. The check for irreversible commands has to
    /// make something of everything. Here it's the other way round.
    fn read(command: &str, language: Language) -> Option<Self> {
        let is_powershell = language == Language::PowerShell;
        // PowerShell takes these for plain quotes.
        if is_powershell && command.contains(|char| matches!(char, '\u{2018}'..='\u{201f}')) {
            return None;
        }
        let is_blank =
            |char: char| is_space(char, language) || char == '\n' || is_powershell && char == '\r';
        let ends_line = |char: char| is_blank(char) && !is_space(char, language);
        let mut rest = command.trim_matches(is_blank);
        // Agents like to say first what they're going to do.
        while rest.starts_with('#') {
            rest = rest[rest.find(ends_line)?..].trim_start_matches(is_blank);
        }
        if is_powershell {
            match rest.strip_prefix('&') {
                Some(program) if program.starts_with(|char| is_space(char, language)) => {
                    rest = program.trim_start_matches(|char| is_space(char, language));
                }
                // This isn't the name of a program, but only a text.
                _ if rest.starts_with(['\'', '"']) => return None,
                _ => {}
            }
        }
        let (mut command, mut rest) = Self::read_one(rest, language)?;
        // In bash, it's the last program of a pipe that has the say.
        while is_powershell && let Some(next) = rest.strip_prefix('|') {
            let filter;
            (filter, rest) = Self::read_one(next.trim_start_matches(is_blank), language)?;
            let name = filter.words.first()?.to_ascii_lowercase();
            if !FILTERS.contains(&&*name) {
                return None;
            }
            command.is_piped = true;
            // They may get lost on the way.
            command.hides_errors |= command.mixes_errors;
        }
        rest.is_empty().then_some(command)
    }

    /// Reads up to the end or to a `|`, and returns what's left.
    fn read_one(mut rest: &str, language: Language) -> Option<(Self, &str)> {
        let is_powershell = language == Language::PowerShell;
        let mut command = Self::default();
        loop {
            rest = rest.trim_start_matches(|char| is_space(char, language));
            if rest.is_empty() || rest.starts_with('|') {
                return Some((command, rest));
            }
            if let Some((after, hides)) = redirection(rest, language)
                && !command.words.is_empty()
            {
                rest = after;
                command.hides_errors |= hides;
                command.mixes_errors |= !hides;
                continue;
            }
            // The next line belongs to this one.
            if !is_powershell && let Some(after) = rest.strip_prefix("\\\n") {
                rest = after;
                continue;
            }
            // A comment, or something that PowerShell takes apart.
            if rest.starts_with('#') || is_powershell && rest.starts_with(['@', ',']) {
                return None;
            }
            let word;
            (word, rest) = match is_powershell {
                true => powershell_word(rest)?,
                false => bash_word(rest)?,
            };
            if rest.starts_with(is_special) {
                return None;
            }
            // From there on, PowerShell has other rules.
            if is_powershell && word.starts_with("--%") {
                return None;
            }
            command.words.push(word);
        }
    }
}

/// Whether it's between two words.
fn is_space(char: char, language: Language) -> bool {
    match language {
        Language::PowerShell => char.is_whitespace() && !matches!(char, '\r' | '\n'),
        Language::Bash => matches!(char, ' ' | '\t'),
    }
}

/// The only redirections that can't fail. Returns what follows, and whether errors are hidden.
fn redirection(text: &str, language: Language) -> Option<(&str, bool)> {
    let nowhere = match language {
        Language::PowerShell => "2>$null",
        Language::Bash => "2>/dev/null",
    };
    let shows = text.strip_prefix("2>&1").map(|after| (after, false));
    let found = shows.or_else(|| text.strip_prefix(nowhere).map(|after| (after, true)));
    let ends = |char| char == '|' || is_space(char, language);
    found.filter(|(after, _)| after.is_empty() || after.starts_with(ends))
}

/// What has a meaning of its own outside of quotes, in both shells.
fn is_special(char: char) -> bool {
    matches!(
        char,
        '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '\r' | '\n'
    )
}

/// Whether a `$` with this behind it is only a variable, or nothing special. It could also be a
/// command, or something that can fail.
fn is_harmless(after: &str, is_quoted: bool) -> bool {
    !after.starts_with(['(', '{', '[']) && (is_quoted || !after.starts_with(['\'', '"']))
}

/// The word at the start of a text, and what follows. `None` if it takes bash to know what it is.
pub fn bash_word(text: &str) -> Option<(String, &str)> {
    let mut word = String::new();
    let mut rest = text.chars();
    let mut quote = None;
    loop {
        let before = rest.as_str();
        let Some(char) = rest.next() else {
            return quote.is_none().then_some((word, ""));
        };
        match (quote, char) {
            (Some(end), _) if char == end => quote = None,
            (Some('\''), _) => word.push(char),
            (None, '\'' | '"') => quote = Some(char),
            (None, ' ' | '\t' | '|') => return Some((word, before)),
            (_, '\\') => match rest.next()? {
                // The line goes on.
                '\n' => {}
                next => {
                    if quote.is_some() && !matches!(next, '$' | '`' | '"' | '\\') {
                        word.push(char);
                    }
                    word.push(next);
                }
            },
            // The output of a command.
            (_, '`') => return None,
            (_, '$') if !is_harmless(rest.as_str(), quote.is_some()) => return None,
            (None, _) if is_special(char) => return Some((word, before)),
            _ => word.push(char),
        }
    }
}

/// The same for PowerShell. It would take some of these for two words, but that makes no difference
/// here. What a backtick or a `#` means outside of quotes depends on what's before it, and nobody
/// needs them there to search for something.
fn powershell_word(text: &str) -> Option<(String, &str)> {
    let mut word = String::new();
    let mut rest = text.chars();
    let mut quote = None;
    loop {
        let before = rest.as_str();
        let Some(char) = rest.next() else {
            return quote.is_none().then_some((word, ""));
        };
        match (quote, char) {
            (Some(end), _) if char == end => match rest.as_str().strip_prefix(end) {
                // Two of them stand for one.
                Some(after) => {
                    word.push(char);
                    rest = after.chars();
                }
                None => quote = None,
            },
            (Some('\''), _) => word.push(char),
            (None, '\'' | '"') => quote = Some(char),
            (None, _) if char == '|' || is_space(char, Language::PowerShell) => {
                return Some((word, before));
            }
            (None, '`' | '#') => return None,
            (_, '`') => word.push(rest.next()?),
            (_, '$') if !is_harmless(rest.as_str(), quote.is_some()) => return None,
            (None, _) if is_special(char) => return None,
            _ => word.push(char),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: Option<&str> = Some("nothing found");
    const DIFFERENCES: Option<&str> = Some("differences found");

    fn check(language: Language, output: &str, expected: Option<&str>, commands: &[&str]) {
        for command in commands {
            let meaning = of_one(command, language, output);
            assert_eq!(meaning, expected, "{language:?}: {command}");
        }
    }

    #[test]
    fn nothing_found() {
        let both = [
            "rg needle",
            "rg -n 'a|b' src",
            "rg -n \"a; b && c > d\" src tests",
            "  rg needle  \n",
            "# Who uses it?\nrg needle",
            "\n# Who\n\n  # uses it?\n  rg needle\n",
            "rg needle 2>&1",
            "rg --files -g '*.{ts,tsx}'",
            "rg \"it's\" 'say \"x\"'",
            "rg 'two\nlines' -U",
            "rg needle $HOME",
            "rg \"$HOME\"",
            "rg 'costs $(5)'",
            "rg 'ends with $'",
            "rg needle~ a=b *.rs [ab]?",
            "grep -rn needle .",
            "git grep needle",
            "git --no-pager -C sub grep -n needle -- '*.rs'",
        ];
        check(Language::Bash, "", NOTHING, &both);
        check(Language::PowerShell, "", NOTHING, &both);
        check(
            Language::Bash,
            "",
            NOTHING,
            &[
                "rg needle 2>/dev/null",
                "/usr/bin/grep needle a",
                "'grep' needle a",
                "grep a\\|b file",
                "grep a\\;b a\\ b",
                "grep \"\\$(a) \\`b\\` \\\"c\\\"\" a",
                "grep needle \\\n  a \\\n  b",
                "git \\\n  grep nee\\\ndle",
                "grep 'it'\\''s' a",
                "egrep needle a",
                "grep @needle ,a",
                "grep a#b 'a'#b",
            ],
        );
        check(
            Language::PowerShell,
            "",
            NOTHING,
            &[
                "rg needle 2>$null",
                "RG.exe needle",
                "& rg needle",
                "&  'C:\\Program Files\\tools\\rg.exe' needle",
                "& \"$env:TOOLS\\rg.exe\" needle",
                "rg 'it''s' \"a \"\"b\"\" `\"c`\" `$(d)\"",
                "rg 'ends with \\' src",
                "rg \"ends with \\\" src",
                "rg needle src\\a,src\\b",
                "# Who uses it?\rrg needle",
                "rg\u{a0}needle",
                "rg $env:USERPROFILE",
                "findstr /s needle *.rs",
                "findstr needle a.txt 2>&1",
                "rg needle | Select-Object -First 20",
                "rg needle src 2>&1|select -Last 3",
                "git grep needle |\n  Sort-Object -Unique | Out-String -Width 200",
                "findstr needle a.txt | sort",
            ],
        );
    }

    #[test]
    fn differences_found() {
        for output in ["", "1c1\n< a\n---\n> b\n"] {
            let commands = ["diff a b", "diff -r a b 2>/dev/null", "cmp a b"];
            check(Language::Bash, output, DIFFERENCES, &commands);
            check(Language::PowerShell, output, DIFFERENCES, &["diff.exe a b"]);
        }
        for language in [Language::Bash, Language::PowerShell] {
            let asked = [
                "git diff --exit-code",
                "git -C sub diff --quiet main -- src",
            ];
            check(language, "", DIFFERENCES, &asked);
            check(language, "diff --git a/a b/a\n", DIFFERENCES, &asked);
            // For example, this may be because a file is missing.
            check(language, "error: Could not access 'a'\n", None, &asked);
            check(language, "", None, &["git diff", "git diff --no-index a b"]);
        }
        check(
            Language::Bash,
            "",
            None,
            &["git diff --quiet --no-index a b 2>/dev/null"],
        );
    }

    #[test]
    fn whatever_isnt_certain_is_a_failure() {
        let both = [
            "",
            "# rg needle",
            "cargo test",
            "ls rg",
            "git status",
            "git log --grep needle",
            "git",
            "$rg needle",
            // Several commands.
            "rg needle; rg other",
            "rg needle;",
            "rg needle\nrg other",
            "rg needle && echo a",
            "rg needle || echo a",
            "rg needle | head",
            "echo a | rg needle",
            "rg needle &",
            "cd sub; rg needle",
            // Something else can fail, too.
            "rg needle > found.txt",
            "rg needle >> found.txt",
            "rg needle 2> errors.txt",
            "rg needle < a.txt",
            "2>&1 rg needle",
            "rg $(cat pattern)",
            "rg \"$(cat pattern)\"",
            "rg ${pattern}",
            "rg \"${pattern}\"",
            "(rg needle)",
            "{ rg needle }",
            "rg needle # why",
            // That's an error of the shell.
            "rg 'needle",
            "rg \"needle",
        ];
        check(Language::Bash, "", None, &both);
        check(Language::PowerShell, "", None, &both);
        check(
            Language::Bash,
            "",
            None,
            &[
                // This ends with 1 if something was found.
                "! grep needle a",
                "time grep needle a",
                "if grep needle a; then echo b; fi",
                "A=1 grep needle a",
                "grep `cat pattern` a",
                "grep \"`cat pattern`\" a",
                "grep $((1 / 0)) a",
                "grep $'a\\'b' a",
                "grep needle a &> b",
                "grep needle a >&2",
                "grep needle a 2>&3",
                "grep needle a 2>/dev/nullx",
                "grep needle {a,b}",
                "grep needle <(cat a)",
                "grep needle a\r\n",
                "GREP needle a",
                "grep\u{a0}needle a",
                "grep needle a\\",
                "grep needle \\\n#'\ngrep other'",
            ],
        );
        check(
            Language::PowerShell,
            "",
            None,
            &[
                "'rg' needle",
                "$found = rg needle",
                "rg needle\rrg other",
                "rg @arguments",
                "rg @'\nneedle\n'@",
                "rg --% needle | more",
                "rg \u{201c}needle\u{201d} src",
                "rg { needle }",
                "rg $x.Trim()",
                "if (rg needle) { 1 }",
                "rg needle `\n src",
                // PowerShell would run this in the background.
                "rg -n`& src",
                "rg $x#'\n; rg other'",
                "rg needle *> $null",
                "findstr needle a.txt 2>$null",
                "Select-String needle a.txt",
            ],
        );
        check(
            Language::PowerShell,
            "",
            None,
            &[
                "rg needle | rg other",
                "rg needle | sort.exe",
                "rg needle | Select-Object -First 3 | rg other",
                "rg needle | Select-Object { $_.Trim() }",
                "rg needle | ForEach-Object { $_ }",
                "rg needle | select -First 3; rg other",
                "rg needle || select -First 3",
                "rg needle |",
                "| select -First 3",
                "echo needle | select -First 3",
                // Nobody may have seen that there's no such file.
                "findstr needle a.txt 2>&1 | select -First 3",
                "diff.exe a b | select -First 3",
                "git diff --quiet | select -First 3",
            ],
        );
        // There's something to read.
        for (command, output) in [
            ("grep -L needle a b", "a\nb\n"),
            ("grep -c needle a", "0\n"),
            ("findstr needle missing", "FINDSTR: Cannot open missing\n"),
            ("rg needle", "a\n"),
            ("git grep needle", "a\n"),
        ] {
            check(Language::Bash, output, None, &[command]);
            check(Language::PowerShell, output, None, &[command]);
        }
    }
}
