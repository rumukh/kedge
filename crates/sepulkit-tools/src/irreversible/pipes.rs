//! The programs in a command, without following what they do.

use std::mem;

use super::{
    Command, Language, Piece, Step, Word, bash, cmd, powershell,
    programs::{self, Script, joined, name},
};

/// Programs that are joined by `|`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipe {
    pub language: Language,
    /// Each with its arguments. What only running it would tell is in there as `$name` or `…`. A part that isn't
    /// a program is a `…` alone. If it has programs in it, those come before this.
    pub programs: Vec<Vec<String>>,
    /// Files that get the output, such as `> a.txt`.
    pub files: Vec<String>,
    /// Whether what it prints is a part of what the command prints, unless it's sent somewhere else. It isn't if
    /// it's a value, as in `$x = a | b`. Only `while (a | b)` in PowerShell isn't recognised.
    pub is_shown: bool,
    /// How to get to its folder from where the command starts, one step after the other. `None` if that's not
    /// certain.
    pub folder: Option<Vec<String>>,
}

/// See [`Pipe::programs`].
const OTHER: &str = "…";

/// Nobody writes longer ones, except for files that are in the middle of them.
const LONGEST: usize = 200_000;
/// How many scripts there can be within others.
const DEEPEST: usize = 5;

/// All of them in the order of the text, also those that may not run.
pub fn pipes(command: &str, language: Language) -> Vec<Pipe> {
    let mut all = Collector {
        all: Vec::new(),
        folder: Some(Vec::new()),
        depth: 0,
        is_shown: true,
    };
    all.script(command, language);
    all.all
}

struct Collector {
    all: Vec<Pipe>,
    /// See [`Pipe::folder`].
    folder: Option<Vec<String>>,
    /// How many scripts there are around this one.
    depth: usize,
    /// See [`Pipe::is_shown`].
    is_shown: bool,
}

impl Collector {
    fn script(&mut self, text: &str, language: Language) {
        if text.len() > LONGEST || self.depth > DEEPEST {
            return;
        }
        let steps = match language {
            Language::Bash => bash::parse(text, 0),
            Language::PowerShell => powershell::parse(text, 0),
        };
        self.add(&steps, language);
    }

    fn add(&mut self, steps: &[Step], language: Language) {
        for step in steps {
            match step {
                Step::Pipeline(commands) => {
                    self.pipe(commands, language);
                    let returns = ["popd", "pop-location"];
                    if step.goes() {
                        self.go(&commands[0], language);
                    } else if returns
                        .iter()
                        .any(|it| step.program().eq_ignore_ascii_case(it))
                    {
                        self.folder = None;
                    }
                }
                Step::Assign(_, values) => self.words(values, language),
                Step::For(_, values, body) => {
                    self.words(values, language);
                    self.maybe(body, language);
                }
                Step::Scope(steps) => self.apart(steps, language),
                Step::Went(steps) => self.add(steps, language),

                Step::While(steps) | Step::Maybe(steps) | Step::Else(steps) => {
                    self.maybe(steps, language)
                }
                Step::Function(_, steps) => self.hidden(|it| it.maybe(steps, language)),
                Step::Parameters(_) | Step::Unclear(_) => {}
            }
        }
    }

    /// Nobody knows if it goes on in the folder where this ends.
    fn maybe(&mut self, steps: &[Step], language: Language) {
        let before = self.folder.clone();
        self.add(steps, language);
        if self.folder != before {
            self.folder = None;
        }
    }

    /// Nobody knows who gets to see what comes out of that.
    fn hidden(&mut self, add: impl FnOnce(&mut Self)) {
        let before = mem::replace(&mut self.is_shown, false);
        add(self);
        self.is_shown = before;
    }

    /// It has a current folder of its own.
    fn apart(&mut self, steps: &[Step], language: Language) {
        let before = self.folder.clone();
        self.add(steps, language);
        self.folder = before;
    }

    fn go(&mut self, command: &Command, language: Language) {
        let line: Vec<String> = command.words.iter().map(shown).collect();
        let mut words = line.iter().skip(1);
        let to = words.find(|word| !word.starts_with('-'));
        let is_known = |word: &&String| !word.starts_with('~') && !word.contains(['$', '…']);
        self.folder = match (to.filter(is_known), &mut self.folder) {
            // In bash, that leads to the home folder.
            (Some(to), Some(folder)) => {
                folder.push(to.clone());
                self.folder.take()
            }
            _ if to.is_none() && language == Language::PowerShell => self.folder.take(),
            _ => None,
        };
    }

    fn pipe(&mut self, commands: &[Command], language: Language) {
        let mut pipe = Pipe {
            language,
            programs: Vec::new(),
            files: Vec::new(),
            is_shown: self.is_shown,
            folder: self.folder.clone(),
        };

        for command in commands {
            self.words(&command.words, language);
            for block in &command.blocks {
                self.hidden(|it| it.apart(block, language));
            }
            let files = command.outputs.iter().map(|file| ("> ", file));
            let files = files.chain(command.additions.iter().map(|file| (">> ", file)));
            let files = files.map(|(sign, file)| (sign, shown(file)));
            pipe.files.extend(
                files
                    .filter(|(_, file)| !is_nowhere(file))
                    .map(|(sign, file)| sign.to_owned() + &file),
            );
            let line: Vec<String> = command.words.iter().map(shown).collect();
            let is_program = !line.is_empty() && !self.inside(&line, language);
            let other = || vec![OTHER.to_owned()];
            pipe.programs.push(if is_program { line } else { other() });
        }
        if pipe.programs.iter().any(|line| line[0] != OTHER) || !pipe.files.is_empty() {
            self.all.push(pipe);
        }
    }

    /// Commands whose output is a part of an argument.
    fn words(&mut self, words: &[Word], language: Language) {
        for piece in words.iter().flat_map(|word| &word.pieces) {
            match piece {
                Piece::Output(steps) | Piece::File(steps) => {
                    self.hidden(|it| it.apart(steps, language));
                }
                _ => {}
            }
        }
    }

    /// A script for another shell among the arguments: `bash -c '...'`. Returns whether that's what it is.
    fn inside(&mut self, line: &[String], language: Language) -> bool {
        let (program, arguments) = (&line[0], &line[1..]);
        let (script, other) = match &*name(program, language) {
            "bash" | "sh" | "zsh" | "dash" => (programs::bash_script(arguments), Language::Bash),
            shell @ ("pwsh" | "powershell") => (
                programs::powershell_script(shell, arguments),
                Language::PowerShell,
            ),
            "cmd" => {
                let at = arguments
                    .iter()
                    .position(|it| it.eq_ignore_ascii_case("/c"));
                let Some(at) = at.filter(|_| self.depth < DEEPEST) else {
                    return false;
                };
                let steps = cmd::parse(&match &arguments[at + 1..] {
                    [script] => script.clone(),
                    line => joined(line, '"'),
                });
                self.depth += 1;
                self.hidden(|it| it.apart(&steps, Language::PowerShell));
                self.depth -= 1;
                return true;
            }
            _ => return false,
        };
        let Script::Text(text, _) = script else {
            return false;
        };
        let before = self.folder.clone();
        self.depth += 1;
        self.hidden(|it| it.script(&text, other));
        self.depth -= 1;
        self.folder = before;
        true
    }
}

/// Whatever is written there is gone.
fn is_nowhere(file: &str) -> bool {
    let nowhere = [
        "/dev/null",
        "$null",
        "nul",
        "/dev/stdout",
        "/dev/stderr",
        "/dev/tty",
    ];
    nowhere.iter().any(|it| file.eq_ignore_ascii_case(it)) || file.starts_with('&')
}

fn shown(word: &Word) -> String {
    let pieces = word.pieces.iter().map(|piece| match piece {
        Piece::Text(text) => text.clone(),
        Piece::Home => "~".into(),
        Piece::Variable(name) => format!("${name}"),
        Piece::List(words) => words.iter().map(shown).collect::<Vec<_>>().join(","),
        _ => "…".into(),
    });
    pieces.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each pipe on a line, with its folder in front of it.
    fn show(command: &str, language: Language) -> String {
        let pipes = pipes(command, language);
        let lines = pipes.iter().map(|pipe| {
            let programs = pipe.programs.iter().map(|line| line.join(" "));
            let line = programs.collect::<Vec<_>>().join(" | ");
            let folder = match &pipe.folder {
                Some(steps) if steps.is_empty() => String::new(),
                Some(steps) => format!("[{}] ", steps.join("/")),
                None => "[?] ".into(),
            };
            [vec![folder + &line], pipe.files.clone()]
                .concat()
                .join(" ")
        });
        lines.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn programs_are_found_wherever_they_are() {
        for (command, expected) in [
            ("cargo test -p a", "cargo test -p a"),
            ("cargo test 2>&1 | tail -5", "cargo test | tail -5"),
            ("a && b || c; d\ne & f", "a\nb\nc\nd\ne\nf"),
            ("if a; then b; else c; fi", "a\nb\nc"),
            ("for x in 1 2; do a $x; done", "a $x"),
            ("echo $(a b) \"`c`\"", "a b\nc\necho … …"),
            ("diff <(a) b", "a\ndiff … b"),
            ("x=$(a); b", "a\nb"),
            ("f() { a; }; f", "a\nf"),
            ("bash -lc 'cd x && a | b'", "cd x\n[x] a | b"),
            ("sh script.sh a", "sh script.sh a"),
            (
                "a > b.txt 2>&1; c >> d 2>/dev/null; > e",
                "a > b.txt\nc >> d\n… > e",
            ),
            ("cat > a.txt <<'EOF'\ncargo test\nEOF\nb", "cat > a.txt\nb"),
        ] {
            assert_eq!(show(command, Language::Bash), expected, "{command}");
        }
        for (command, expected) in [
            (
                "cargo test 2>&1 | Select-Object -Last 5",
                "cargo test | Select-Object -Last 5",
            ),
            (
                "& 'C:\\a b\\c.exe' d; if ($x) { e } else { f }",
                "C:\\a b\\c.exe d\nwrite-output $x\ne\nf",
            ),
            (
                "1..3 | ForEach-Object { a $_ }",
                "a $_\nwrite-output … | ForEach-Object",
            ),
            ("$x = a b; try { c } catch { d }", "a b\nc\nd"),
            ("cmd /c \"a b && c\"", "a b\nc"),
            (
                "a *> b.txt; c 2>$null | Out-File d.txt",
                "a > b.txt\nc | Out-File d.txt",
            ),
            ("pwsh -NoProfile -Command \"a; b\"", "a\nb"),
        ] {
            assert_eq!(show(command, Language::PowerShell), expected, "{command}");
        }
    }

    #[test]
    fn only_what_is_surely_shown_counts_as_shown() {
        let is_shown = |command: &str, language| {
            let pipes = pipes(command, language);
            let mut those = pipes.iter().filter(|it| it.programs[0][0] == "a");
            let first = those.next().unwrap_or_else(|| panic!("{command}"));
            assert!(those.all(|it| it.is_shown == first.is_shown), "{command}");
            first.is_shown
        };
        for (command, language) in [
            ("a | b", Language::Bash),
            ("cd x && a 2>&1 | b || c", Language::Bash),
            ("if x; then a; fi; for x in 1 2; do a; done", Language::Bash),
            ("a | b; c > /dev/null", Language::Bash),
            ("a 2>$null | b", Language::PowerShell),
            ("if ($x) { a } else { a | b }", Language::PowerShell),
            (
                "try { a } catch { c }; foreach ($y in $x) { a }",
                Language::PowerShell,
            ),
        ] {
            assert!(is_shown(command, language), "{command}");
        }
        for command in [
            "x=$(a | b)",
            "echo \"`a`\"",
            "(a; b) | head",
            "for x in 1 2; do a; done | head",
            "f() { a; }; f",
            "diff <(a) b",
            "bash -c 'a' | head",
        ] {
            assert!(!is_shown(command, Language::Bash), "{command}");
        }
        for command in [
            "$x = a | b; $x",
            "$null = a",
            "$x = @(a)",
            "$x = if ($y) { a }",
            "$x = foreach ($y in $z) { a }",
            "$x = & { a }",
            "if (a) { b }",
            "foreach ($x in a) { b }",
            "switch (a) { 1 { b } }",
            "[void](a)",
            "\"$(a)\"",
            "b (a)",
            "& { a } | b",
            "1..3 | % { a }",
            "function f { a }; f",
            "cmd /c \"a\"",
        ] {
            assert!(!is_shown(command, Language::PowerShell), "{command}");
        }
    }

    #[test]
    fn folders_are_followed_as_long_as_they_are_certain() {
        for (command, expected) in [
            ("cd web && a && b", "cd web\n[web] a\n[web] b"),
            (
                "cd web\ncd src; a; (cd ../b; c); d",
                "cd web\n[web] cd src\n[web/src] a\n[web/src] cd ../b\n[web/src/../b] c\n[web/src] d",
            ),
            ("cd \"$x\" && a", "cd $x\n[?] a"),
            ("cd; a", "cd\n[?] a"),
            ("cd ~/b; a", "cd ~/b\n[?] a"),
            ("cd /b; a", "cd /b\n[/b] a"),
            ("[ -d web ] && cd web; a", "[ -d web ]\ncd web\n[?] a"),
            ("for x in a b; do cd $x; c; done; d", "cd $x\n[?] c\n[?] d"),
            ("cd web || exit 1; a", "cd web\n[web] exit 1\n[web] a"),
        ] {
            assert_eq!(show(command, Language::Bash), expected, "{command}");
        }
        for (command, expected) in [
            ("Set-Location web; a", "Set-Location web\n[web] a"),
            ("cd web && a", "cd web\n[web] a"),
            (
                "Push-Location web; a; Pop-Location; b",
                "Push-Location web\n[web] a\n[web] Pop-Location\n[?] b",
            ),
            (
                "Set-Location -LiteralPath 'a b'; c",
                "Set-Location -LiteralPath a b\n[a b] c",
            ),
        ] {
            assert_eq!(show(command, Language::PowerShell), expected, "{command}");
        }
    }
}
