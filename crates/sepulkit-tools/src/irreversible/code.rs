//! What the code in a command does to files: `python -c "..."`, `node -e "..."`, or the same through a
//! pipe.
//!
//! Nothing here understands these languages. It only looks for functions that delete or replace files
//! or start other programs, and for paths that are written down right there. Everything else is
//! something that only running it would tell.

use std::{cell::Cell, collections::HashMap};

use super::{UNKNOWN, files::within, programs::has_file, walk::MOST};

#[derive(Debug, PartialEq)]
pub enum Does {
    Deletes(String),
    Replaces(String),
    Adds(String),
    /// Goes to another folder for all that follows.
    Goes(String),
    /// Runs this script in a shell.
    Runs(String),
    /// Runs this program with its arguments.
    Starts(Vec<String>),
}

/// Interpreters, the options that have code behind them, and the letters that take the rest of an
/// option for themselves.
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("python", "-c", "WXm"),
    ("node tsx ts-node bun", "-e --eval -p --print", "r"),
    ("deno", "eval", ""),
    ("ruby", "-e", "rICEFKTWx"),
    ("perl", "-e -E", "mMIFCDVdx"),
    ("php", "-r", "dzcfSt"),
];

/// Functions by their last names. Those with a dot are only meant with the part in front of it, and
/// those behind a `=` only without anything in front of them.
const DELETING: &str = "rmtree rmSync unlink unlinkSync rmdirSync removedirs rm_rf rm_r rm_f \
     remove_dir remove_tree emptyDirSync rimraf rimrafSync os.remove fs.rm fsp.rm promises.rm \
     File.delete FileUtils.rm Deno.remove Deno.removeSync fs.removeSync =remove =rm";
const REPLACING: &str = "write_text write_bytes writeFileSync writeFile truncateSync \
     createWriteStream writeTextFile writeTextFileSync file_put_contents File.write Bun.write";
const ADDING: &str = "appendFileSync appendFile";
/// The second argument is what they replace.
const COPYING: &str = "shutil.move shutil.copy shutil.copyfile shutil.copy2 os.rename os.replace \
     renameSync copyFileSync fs.rename fs.copyFile FileUtils.mv FileUtils.cp File.rename";
const RUNNING: &str = "os.system os.popen subprocess.run subprocess.call subprocess.check_call \
     subprocess.check_output subprocess.Popen execSync =system Kernel.system shell_exec";
/// The program is one argument, and all of its own are another one.
const STARTING: &str = "execFileSync spawnSync execFile spawn";
/// The address is what they delete.
const SENDING: &str = "requests.delete httpx.delete axios.delete";
/// What these return is still about the paths that they get. Of all others, nobody knows it.
const KEEPING: &str = "join joinpath resolve Path PurePath str String expanduser expand_path abspath \
     realpath normpath fspath glob iglob rglob listdir scandir iterdir readdirSync list sorted get \
     getenv";

/// Longer values and arguments aren't followed any more.
const LONGEST: usize = 4_000;
const MOST_TOKENS: usize = 200;
/// In an expression, one of them costs as much as this many characters.
const TOKEN: usize = 50;

fn is_language(name: &str) -> bool {
    let mut all = LANGUAGES.iter().flat_map(|(names, ..)| names.split(' '));
    all.any(|it| it == name)
}

/// If code comes behind an option, returns what of it is part of the same argument: nothing for `-c` and
/// `-uc`, and all of it for `-ne'...'`. In `-rdate`, there's none.
pub fn behind<'a>(name: &str, argument: &'a str) -> Option<&'a str> {
    let mut languages = LANGUAGES.iter();
    let known = languages.find(|(names, ..)| names.split(' ').any(|it| it == name));
    let (_, options, taking) = known?;
    if options.split(' ').any(|option| option == argument) {
        return Some("");
    }
    let options = || options.split(' ').filter_map(|it| it.strip_prefix('-'));
    let letters = argument.strip_prefix('-')?;
    let is_option = |letter: char| options().any(|it| it.len() == 1 && it.starts_with(letter));
    let is_taking = |letter: char| taking.contains(letter) || !letter.is_ascii_alphanumeric();
    let at = letters.find(|letter| is_option(letter) || is_taking(letter))?;
    let code = letters[at..].strip_prefix(is_option)?;
    // `node -pe`
    Some(if code.chars().all(is_option) {
        ""
    } else {
        code
    })
}

/// The module in `python -mjson.tool`. For `python -m x`, it's empty.
pub fn module(option: &str) -> Option<&str> {
    let letters = option.strip_prefix('-')?;
    let letters = letters.trim_start_matches(|it| "bBdEhiIOPqsSuv".contains(it));
    letters.strip_prefix('m')
}

/// The code that a program gets, if it's an interpreter.
pub fn of(name: &str, arguments: &[String], input: &[String]) -> Option<String> {
    if !is_language(name) {
        return None;
    }
    let mut codes = arguments.iter().enumerate();
    if let Some((at, code)) = codes.find_map(|(at, it)| Some((at, behind(name, it)?))) {
        return match code {
            "" => arguments.get(at + 1).cloned(),
            code => Some(code.into()),
        };
    }
    let has_module = || {
        let own = arguments.iter().take_while(|it| *it != "-");
        name == "python" && own.into_iter().any(|it| module(it).is_some())
    };
    let is_from_pipe = !input.is_empty() && !has_module() && !has_file(name, arguments);
    is_from_pipe.then(|| input.join("\n"))
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// With everything in front of it that has dots, as in `os.path.join`.
    Name(String),
    Text {
        text: String,
        /// Whether names in curly brackets stand for their values.
        is_template: bool,
    },
    Sign(char),
}

/// Paths in the home folder start with `~`. `temporary` is the folder for temporary files, and `left` is how
/// many more characters to look at.
pub fn look_through(code: &str, language: &str, temporary: &str, left: &Cell<usize>) -> Vec<Does> {
    let tokens = tokens(code, language);
    let ends = ends(&tokens);
    // In these, a list of files is as good as one, and nothing needs brackets.
    let is_loose = ["ruby", "perl"].contains(&language);
    let mut scan = Scan {
        tokens: &tokens,
        ends: &ends,
        variables: HashMap::new(),
        temporary,
        left,
    };
    let mut found = Vec::new();
    for at in 0..tokens.len() {
        let Token::Name(name) = &tokens[at] else {
            continue;
        };
        let after = tokens.get(at + 1);
        if after == Some(&Token::Sign('=')) && tokens.get(at + 2) != after {
            let values = scan.values(scan.up_to(at + 2, "\n;"));
            scan.variables.insert(name.clone(), values);
            continue;
        }
        if ["in", "of"].contains(&name.as_str())
            && let Some(Token::Name(item)) = at.checked_sub(1).and_then(|at| tokens.get(at))
        {
            let values = scan.values(scan.up_to(at + 1, "\n:{"));
            scan.variables.insert(item.clone(), values);
            continue;
        }
        let is = |names: &str| {
            names
                .split_whitespace()
                .any(|it| match it.strip_prefix('=') {
                    Some(it) => name == it,
                    None => name.strip_suffix(it).is_some_and(|start| {
                        start.is_empty() || start.ends_with('.') || it.contains('.')
                    }),
                })
        };
        let kinds = [
            DELETING, REPLACING, ADDING, COPYING, RUNNING, STARTING, SENDING, "open", "chdir",
        ];
        let Some(kind) = kinds.into_iter().find(|names| is(names)) else {
            continue;
        };
        let given = scan.arguments(at);
        let first = given.first().map(|it| scan.values(it)).unwrap_or_default();
        let itself = scan.receiver(at);
        match kind {
            DELETING => {
                let rest = given.iter().skip(1).filter(|_| is_loose);
                let rest = rest.flat_map(|it| scan.values(it));
                let mut first = match first.is_empty() {
                    true => itself,
                    false => first,
                };
                // Without brackets, it may only say where the function is from.
                if first.is_empty() && after == Some(&Token::Sign('(')) {
                    first.push(UNKNOWN.into());
                }
                found.extend(first.into_iter().chain(rest).map(Does::Deletes));
            }
            // `Path(x).write_text(y)`
            REPLACING if name.contains("write_") => {
                found.extend(itself.into_iter().map(Does::Replaces));
            }
            REPLACING => found.extend(first.into_iter().map(Does::Replaces)),
            ADDING => found.extend(first.into_iter().map(Does::Adds)),
            COPYING => {
                let to = given.get(1).map(|it| scan.values(it)).unwrap_or_default();
                found.extend(to.into_iter().map(Does::Replaces));
            }
            RUNNING => {
                let is_list = given.first().and_then(|it| it.first()) == Some(&Token::Sign('['));
                match is_list {
                    true => found.push(Does::Starts(first)),
                    false => found.extend(first.into_iter().map(Does::Runs)),
                }
            }
            STARTING => {
                let more = given.get(1).map(|it| scan.values(it)).unwrap_or_default();
                found.push(Does::Starts([first, more].concat()));
            }
            SENDING => found.extend(first.into_iter().map(|address| {
                let line = ["curl", "-X", "DELETE", &address];
                Does::Starts(line.map(Into::into).into())
            })),
            "chdir" => found.extend(first.into_iter().take(1).map(Does::Goes)),
            _ => {
                // `open(x, 'w')` and `Path(x).open('w')`
                let texts = given.iter().flat_map(|it| it.iter());
                let mode = texts.rev().find_map(|token| match token {
                    Token::Text { text, .. } if text.chars().all(|it| "rwabxt+".contains(it)) => {
                        Some(text)
                    }
                    _ => None,
                });
                let files = match itself.is_empty() {
                    true => first,
                    false => itself,
                };
                match mode {
                    Some(mode) if mode.contains('w') => {
                        found.extend(files.into_iter().map(Does::Replaces));
                    }
                    Some(mode) if mode.contains('a') => {
                        found.extend(files.into_iter().map(Does::Adds));
                    }
                    _ => {}
                }
            }
        }
    }
    found.truncate(MOST);
    found
}

struct Scan<'a> {
    tokens: &'a [Token],
    /// Where each bracket has its counterpart.
    ends: &'a HashMap<usize, usize>,
    /// What's known of their values.
    variables: HashMap<String, Vec<String>>,
    temporary: &'a str,
    left: &'a Cell<usize>,
}

impl<'a> Scan<'a> {
    /// From here on, up to one of these signs or to a bracket that was open before.
    fn up_to(&self, start: usize, signs: &str) -> &'a [Token] {
        let tokens = self.tokens;
        let mut at = start;
        while let Some(token) = tokens.get(at).filter(|_| at < start + MOST_TOKENS) {
            match token {
                Token::Sign(sign) if signs.contains(*sign) || ")]}".contains(*sign) => break,
                _ => at = self.ends.get(&at).map_or(at, |end| *end) + 1,
            }
        }
        &tokens[start.min(tokens.len())..at.min(tokens.len())]
    }

    /// The arguments of the function at this place.
    fn arguments(&self, at: usize) -> Vec<&'a [Token]> {
        let has_brackets = self.tokens.get(at + 1) == Some(&Token::Sign('('));
        let mut start = at + 1 + usize::from(has_brackets);
        let end = if has_brackets { "" } else { "\n;{" };
        let mut arguments = Vec::new();
        while arguments.len() < MOST {
            let argument = self.up_to(start, &format!("{end},"));
            start += argument.len() + 1;
            arguments.push(argument);
            if self.tokens.get(start - 1) != Some(&Token::Sign(',')) {
                break;
            }
        }
        arguments
    }

    /// What's in front of the dot: `x.unlink()` or `Path('x').unlink()`.
    fn receiver(&self, at: usize) -> Vec<String> {
        let Token::Name(name) = &self.tokens[at] else {
            return Vec::new();
        };
        match name.rsplit_once('.') {
            Some(("", _)) => {
                let end = at.checked_sub(1);
                let start = end.and_then(|end| self.ends.get(&end).map(|start| (*start, end)));
                let Some((start, end)) = start.filter(|(start, end)| start < end) else {
                    return Vec::new();
                };
                let of = start.checked_sub(1).map(|at| &self.tokens[at]);
                if of == Some(&Token::Name("require".into())) {
                    return Vec::new();
                }
                self.values(&self.tokens[start + 1..end.min(start + MOST_TOKENS)])
            }
            Some((object, _)) => self.variables.get(object).cloned().unwrap_or_default(),
            None => Vec::new(),
        }
    }

    /// All that an expression can stand for. A part that isn't known makes a path unknown.
    fn values(&self, tokens: &[Token]) -> Vec<String> {
        let is = |token: &Token, signs: &str| matches!(token, Token::Sign(sign) if signs.contains(*sign));
        // `a + b`, `Path(a) / b` and `join(a, b)`
        let is_sum = tokens.iter().any(|token| is(token, "+."));
        let is_path = tokens.iter().any(|token| {
            is(token, "/")
                || matches!(token, Token::Name(name)
                    if ["join", "resolve", "joinpath"].iter().any(|end| name.ends_with(end)))
        });
        let mut all: Vec<String> = Vec::new();
        for (at, token) in tokens.iter().enumerate().take(MOST_TOKENS) {
            let length: usize = all.iter().map(String::len).sum();
            let left = self.left.get().saturating_sub(TOKEN + length);
            self.left.set(left);
            if left == 0 {
                // Then it's too long anyway.
                return Vec::new();
            }
            let values = match token {
                Token::Sign(_) => continue,
                Token::Text { text, .. } if ["HOME", "USERPROFILE"].contains(&&**text) => {
                    vec!["~".into()]
                }
                Token::Text { text, is_template } => match is_template {
                    true => vec![self.filled(text)],
                    false => vec![text.clone()],
                },
                Token::Name(name) => {
                    let last = name.rsplit('.').next().unwrap_or_default();
                    // `os.environ['HOME']`
                    let is_known = ["environ", "ENV", "$ENV"].contains(&last)
                        || tokens.get(at + 1).is_some_and(|next| is(next, "("))
                            && KEEPING.split_whitespace().any(|it| it == last);
                    match self.variable(name) {
                        Some(values) => values,
                        None if is_known || !(is_sum || is_path) => continue,
                        None => vec![UNKNOWN.into()],
                    }
                }
            };
            if all.is_empty() || !(is_sum || is_path) {
                all.extend(values);
            } else {
                let both = all.iter().flat_map(|start| {
                    values.iter().map(move |end| match is_sum {
                        true => format!("{start}{end}"),
                        false if end.starts_with(['/', '~']) || end.contains(':') => end.clone(),
                        false => within(start, end),
                    })
                });
                all = both.take(MOST).collect();
            }
        }
        all.truncate(MOST);
        for value in &mut all {
            if value.len() > LONGEST {
                *value = UNKNOWN.into();
            }
        }
        all
    }

    fn variable(&self, name: &str) -> Option<Vec<String>> {
        let last = name.rsplit('.').next().unwrap_or_default();
        if ["HOME", "USERPROFILE", "homedir"].contains(&last)
            || ["Path.home", "Dir.home"]
                .iter()
                .any(|it| name.ends_with(it))
        {
            return Some(vec!["~".into()]);
        }
        let temporary = self.temporary;
        self.variables.get(name).cloned().or_else(|| match last {
            "tmpdir" | "gettempdir" => Some(vec![temporary.into()]),
            "mkdtemp" | "mkdtempSync" | "mkstemp" | "mktemp" => {
                Some(vec![format!("{temporary}/{UNKNOWN}")])
            }
            _ => None,
        })
    }

    /// `f"{a}/b"`, `` `${a}/b` `` and `"#{a}/b"`
    fn filled(&self, text: &str) -> String {
        let mut filled = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('{') {
            filled.push_str(before.trim_end_matches(['$', '#']));
            let (name, after) = after.split_once('}').unwrap_or((after, ""));
            let name = name.trim().trim_end_matches("()");
            let value = self
                .variable(name)
                .and_then(|values| values.into_iter().next());
            filled.push_str(&value.unwrap_or_else(|| UNKNOWN.into()));
            rest = after;
            if filled.len() > LONGEST {
                return UNKNOWN.into();
            }
        }
        filled + rest
    }
}

/// Where each bracket has its counterpart, in both directions.
fn ends(tokens: &[Token]) -> HashMap<usize, usize> {
    let mut open = Vec::new();
    let mut ends = HashMap::new();
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Sign('(' | '[' | '{') => open.push(at),
            Token::Sign(')' | ']' | '}') => {
                if let Some(start) = open.pop() {
                    ends.insert(start, at);
                    ends.insert(at, start);
                }
            }
            _ => {}
        }
    }
    // Only forwards for those that open, and only backwards for those that close.
    ends
}

fn tokens(code: &str, language: &str) -> Vec<Token> {
    let has_hashes = ["python", "ruby", "perl", "php"].contains(&language);
    let is_name = |char: char| char.is_alphanumeric() || "_$@".contains(char);
    let mut tokens = Vec::new();
    let mut rest = code;
    while let Some(next) = rest.chars().next() {
        let is_comment = next == '#' && has_hashes || rest.starts_with("//") && !has_hashes;
        if is_comment {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }
        let end = rest.find(|char| !is_name(char)).unwrap_or(rest.len());
        let quote = rest[end..].chars().next().filter(|it| "'\"`".contains(*it));
        // `r'...'` and `f"..."`
        let is_prefix = end <= 2 && rest[..end].chars().all(|it| "rRbBfFuU".contains(it));
        if let Some(quote) = quote.filter(|_| is_prefix) {
            let prefix = rest[..end].to_lowercase();
            let (text, after) = text(&rest[end..], quote, prefix.contains('r'));
            let is_template = prefix.contains('f') || quote == '`' || language == "ruby";
            tokens.push(Token::Text { text, is_template });
            rest = after;
        } else if end > 0 || next == '.' && rest[1..].starts_with(is_name) {
            let is_part = |char: char| is_name(char) || char == '.';
            let end = rest.find(|char| !is_part(char)).unwrap_or(rest.len());
            // `$x->unlink` isn't about files, but `a. "b"` is a sum in Perl.
            let name = rest[..end].trim_end_matches('.');
            tokens.push(Token::Name(name.replace("fs.promises.", "promises.")));
            rest = &rest[name.len()..];
        } else {
            if !next.is_whitespace() || next == '\n' {
                tokens.push(Token::Sign(next));
            }
            rest = &rest[next.len_utf8()..];
        }
    }
    tokens
}

/// Takes a text off, from its quote on. Without an end, it's over at the end of the line.
fn text(rest: &str, quote: char, is_raw: bool) -> (String, &str) {
    let triple = quote.to_string().repeat(3);
    let (end, may_go_on) = match rest.starts_with(&triple) {
        true => (triple.as_str(), true),
        false => (&triple[..1], quote == '`'),
    };
    let mut text = String::new();
    let mut rest = &rest[end.len()..];
    while let Some(next) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix(end) {
            return (text, after);
        }
        if next == '\n' && !may_go_on {
            break;
        }
        rest = &rest[next.len_utf8()..];
        if next != '\\' || is_raw {
            text.push(next);
            continue;
        }
        let Some(escaped) = rest.chars().next() else {
            break;
        };
        match escaped {
            'n' => text.push('\n'),
            't' => text.push('\t'),
            '\\' | '\'' | '"' | '`' => text.push(escaped),
            _ => text.extend(['\\', escaped]),
        }
        rest = &rest[escaped.len_utf8()..];
    }
    (text, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(language: &str, code: &str, expected: &str) {
        let found = look_through(code, language, "/tmp", &Cell::new(LONGEST * 1_000))
            .into_iter()
            .map(|does| match does {
                Does::Deletes(path) => format!("-{path}"),
                Does::Replaces(path) => format!(">{path}"),
                Does::Adds(path) => format!("+{path}"),
                Does::Goes(path) => format!("cd {path}"),
                Does::Runs(script) => format!("sh {script}"),
                Does::Starts(line) => format!("run {}", line.join("|")),
            });
        let found: Vec<String> = found.map(|it| it.replace(UNKNOWN, "?")).collect();
        assert_eq!(found.join(", "), expected, "{code}");
    }

    #[test]
    fn python() {
        for (code, expected) in [
            (
                "import shutil; shutil.rmtree('/a/b', ignore_errors=True)",
                "-/a/b",
            ),
            ("from os import remove\nremove(\"a\") # '", "-a"),
            (
                "import os.path\nos.remove(r'C:\\new'); os.unlink('C:\\\\new')",
                "-C:\\new, -C:\\new",
            ),
            (
                "p = '/a'\nx = 1\nos.remove(p + '/b.txt')\nos.remove(x)",
                "-/a/b.txt, -?",
            ),
            (
                "d = os.path.join(os.path.expanduser('~'), 'b')\nshutil.rmtree(d)",
                "-~/b",
            ),
            (
                "from pathlib import Path\n(Path.home() / 'b').unlink()",
                "-~/b",
            ),
            ("p = Path('/a'); p.unlink(); p.write_text('b')", "-/a, >/a"),
            ("shutil.rmtree(f'{Path.home()}/a/{x}')", "-~/a/?"),
            ("shutil.rmtree(os.path.join(tmp, 'a'))", "-?/a"),
            ("shutil.rmtree(os.environ['HOME'] + '/a')", "-~/a"),
            ("for p in ['a', '/b']:\n    os.remove(p)", "-a, -/b"),
            (
                "for p in glob.glob('/b/*.txt'):\n    os.remove(p)",
                "-/b/*.txt",
            ),
            (
                "for f in os.listdir('/a'):\n    os.remove(os.path.join('/a', f))",
                "-/a",
            ),
            (
                "open('/a', 'w').write(open('/b').read()); open('/c', mode='a')",
                ">/a, +/c",
            ),
            ("Path('/a').open('wb'); open('/b', 'rb'); print('w')", ">/a"),
            ("shutil.move('/a', '/b'); os.chdir('/c')", ">/b, cd /c"),
            (
                "os.system('rm -rf /a'); subprocess.run(['rm', '-r', '/b'])",
                "sh rm -rf /a, run rm|-r|/b",
            ),
            (
                "x = '''it's\nos.remove(\"/a\")'''; y.remove('/b'); del z",
                "",
            ),
            (
                "shutil.rmtree(tempfile.mkdtemp()); print(\"os.remove('/a')\")",
                "-/tmp/?",
            ),
            (
                "d = os.path.join(tempfile.gettempdir(), 'a')\nshutil.rmtree(d)\nos.remove(f'{tempfile.gettempdir()}/b')",
                "-/tmp/a, -/tmp/b",
            ),
            ("a = 'x'\n", ""),
            (
                "requests.delete('https://a.example/b', timeout=5)",
                "run curl|-X|DELETE|https://a.example/b",
            ),
            (
                "os.remove(f() + '/a'); os.remove(x[0] + '/a')",
                "-?/a, -??/a",
            ),
            ("shutil.rmtree(a if b else '/c')", "-/c"),
        ] {
            check("python", code, expected);
        }
        // A value can't grow without end, and nothing here goes in circles.
        let doubled = format!("a = '/x'\n{}os.remove(a)", "a = a + a\n".repeat(200));
        let left = Cell::new(LONGEST * 1_000);
        let found = look_through(&doubled, "python", "/tmp", &left);
        let is_short = |path: &String| path.starts_with(UNKNOWN) && path.len() <= 2 * LONGEST;
        assert!(matches!(&*found, [Does::Deletes(path)] if is_short(path)));
        let nested = "os.remove(".repeat(3_000);
        let found = look_through(&nested, "python", "/tmp", &left);
        assert!(found.iter().all(|it| *it == Does::Deletes(UNKNOWN.into())));
    }

    #[test]
    fn others() {
        for (language, code, expected) in [
            (
                "node",
                "require('fs').rmSync('/a', { recursive: true }) // '",
                "-/a",
            ),
            (
                "node",
                "const { rm } = require('fs/promises'); await rm(`${os.homedir()}/a`)",
                "-~/a",
            ),
            (
                "node",
                "for (const p of ['a', 'b']) { fs.unlinkSync(p) }",
                "-a, -b",
            ),
            (
                "node",
                "fs.unlink('/a', e => console.log('/b')); map.delete('/c')",
                "-/a",
            ),
            (
                "node",
                "fs.writeFileSync(path.join('/a', 'b'), 'c'); fs.appendFileSync('/d', 'e')",
                ">/a/b, +/d",
            ),
            (
                "node",
                "execSync('git push -f'); spawnSync('rm', ['-r', '/a'])",
                "sh git push -f, run rm|-r|/a",
            ),
            ("node", "a == b; process.chdir('/a')", "cd /a"),
            (
                "ruby",
                "FileUtils.rm_rf ['/a', \"#{Dir.home}/b\"]; File.write('/c', 'd')",
                "-/a, -~/b, >/c",
            ),
            ("ruby", "h.delete('/a'); system 'rm -r /b'", "sh rm -r /b"),
            (
                "perl",
                "my $d = '/a'; unlink $d . '/b', '/c' or die",
                "-/a/b, -/c",
            ),
            (
                "php",
                "unlink('/a'); // x\nfile_put_contents('/b', 'c');",
                "-/a, >/b",
            ),
        ] {
            check(language, code, expected);
        }
    }

    #[test]
    fn code_is_found() {
        let of = |line: &str, input: &str| {
            let words = super::super::programs::split(line);
            let input: Vec<String> = Some(input.into())
                .filter(|it: &String| !it.is_empty())
                .into_iter()
                .collect();
            super::of(&words[0], &words[1..], &input).unwrap_or_default()
        };
        for (line, input, expected) in [
            ("python -c \"a b\" x", "", "a b"),
            ("python -uc a", "", "a"),
            ("python -Ic a", "", "a"),
            ("node -pe a", "", "a"),
            ("ruby -wE a -e b", "", "b"),
            ("python - x", "a", "a"),
            ("python", "a", "a"),
            ("python x.py", "a", ""),
            ("python -m x", "a", ""),
            ("node --import tsx -e a", "", "a"),
            ("node -p a", "", "a"),
            ("deno eval a", "", "a"),
            ("ruby -rdate -e a", "", "a"),
            ("perl -i -pe a x.txt", "", "a"),
            ("perl -lane a x.txt", "", "a"),
            ("git -c a", "b", ""),
        ] {
            assert_eq!(of(line, input), expected, "{line}");
        }
    }
}
