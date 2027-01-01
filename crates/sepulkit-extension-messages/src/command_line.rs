//! What an extension may run, as it's written in `needs.programs`.
//!
//! That's either the name of a program, and then it can have any arguments. Or it's a whole command line, and
//! then nothing else. There's only one way to write a command line, so two of them are the same if their texts
//! are. And nobody has to know the rules of a shell to see what runs:
//!
//! - Words are separated by one space. Those that are empty or have spaces in them are between quotes.
//! - Words with a quote in them can't be written at all.
//! - Variables come first: `LEVEL=debug node server.js`.

use std::collections::BTreeMap;

use crate::{manifest::Need, words::is_hidden};

/// In characters. The user reads it.
const LONGEST: usize = 300;

/// Where a package comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shelf {
    Npm,
    Python,
}

/// These get a package from the internet and run it. It's the first word after this, unless there are options
/// for it. The last part comes before the version of such a first word.
const FETCHING: [(&str, Shelf, &str); 11] = [
    ("npx", Shelf::Npm, "@"),
    ("npm exec", Shelf::Npm, "@"),
    ("npm x", Shelf::Npm, "@"),
    ("pnpx", Shelf::Npm, "@"),
    ("pnpm dlx", Shelf::Npm, "@"),
    ("yarn dlx", Shelf::Npm, "@"),
    ("bunx", Shelf::Npm, "@"),
    ("bun x", Shelf::Npm, "@"),
    ("uvx", Shelf::Python, "@"),
    ("uv tool run", Shelf::Python, "@"),
    ("pipx run", Shelf::Python, "=="),
];

/// With one of these, they only run what's there already.
const ONLY_LOCAL: [&str; 3] = ["--no", "--no-install", "--offline"];

/// Writes it down. `None` if that isn't possible.
pub fn command_line(
    variables: &BTreeMap<String, String>,
    program: &str,
    arguments: &[String],
) -> Option<String> {
    let variables = variables.iter();
    let variables = variables.map(|(name, value)| format!("{name}={value}"));
    let words: Vec<String> = variables
        .chain([program.to_owned()])
        .chain(arguments.iter().cloned())
        .collect();
    write(&words)
}

fn write(words: &[String]) -> Option<String> {
    let write = |word: &String| {
        let is_plain = !word.is_empty() && !word.contains(' ');
        let is_possible = !word.contains(['"', '`']) && !is_hidden(word);
        is_possible.then(|| match is_plain {
            true => word.clone(),
            false => format!("\"{word}\""),
        })
    };
    let words: Option<Vec<String>> = words.iter().map(write).collect();
    words.map(|words| words.join(" "))
}

/// The words of a command line, if it's written in the right way.
fn read(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut rest = line;
    loop {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => rest.split_at(rest.find(' ').unwrap_or(rest.len())),
        };
        words.push(word.to_owned());
        match after.strip_prefix(' ') {
            Some(more) => rest = more,
            None if after.is_empty() => break,
            None => return None,
        }
    }
    (write(&words)? == line).then_some(words)
}

/// The same without its variables.
fn read_program(line: &str) -> Option<Vec<String>> {
    let words = read(line)?.into_iter();
    Some(words.skip_while(|word| is_variable(word)).collect())
}

/// Whether it's about a whole command line, and not about a program.
pub fn is_whole(need: &str) -> bool {
    need.contains([' ', '='])
}

/// The name of the program in it.
pub fn program_of(need: &str) -> String {
    let words = read_program(need).unwrap_or_default();
    words.into_iter().next().unwrap_or_else(|| need.to_owned())
}

/// The one that lets an extension run this.
pub fn allowing<'a>(
    needs: &'a [Need],
    variables: &BTreeMap<String, String>,
    program: &str,
    arguments: &[String],
) -> Option<&'a Need> {
    let line = command_line(variables, program, arguments);
    let is_it = |need: &&Need| match is_whole(&need.name) {
        true => line.as_ref() == Some(&need.name),
        false => need.name == program,
    };
    needs.iter().find(is_it)
}

/// `git`, but nothing that could look like a sentence.
fn is_program(name: &str) -> bool {
    let is_fine =
        |char: char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_' | '.' | '+');
    name.starts_with(|char: char| char.is_ascii_alphanumeric())
        && name.len() <= 60
        && name.chars().all(is_fine)
}

fn is_variable(word: &str) -> bool {
    let name = word.split_once('=').map_or("", |(name, _)| name);
    let is_fine = |char: char| char.is_ascii_alphanumeric() || char == '_';
    name.starts_with(|char: char| is_fine(char) && !char.is_ascii_digit())
        && name.chars().all(is_fine)
}

/// What's wrong with something in `needs.programs`, in words for the author.
pub fn problem(need: &str) -> Option<String> {
    if !is_whole(need) {
        return (!is_program(need)).then(|| {
            format!(
                "`{need}` in `needs.programs` isn't the name of a program. Write only that, such as \
                 `git`, without a path."
            )
        });
    }
    if need.chars().count() > LONGEST {
        return Some(format!(
            "A command line in `needs.programs` has more than {LONGEST} characters, and the user has \
             to read it: `{need}`"
        ));
    }
    let words = read_program(need);
    let Some(words) = words.filter(|words| words.first().is_some_and(|it| is_program(it))) else {
        return Some(format!(
            "`{need}` in `needs.programs` isn't a command line, such as `git status --short`. It \
             starts with the name of a program, without a path. There's one space between two words, \
             and a word with spaces in it is between \"\". If a word has a quote in it, write only the \
             name of the program here. Then it can have any arguments."
        ));
    };
    without_version(&words).map(|(package, example)| {
        format!(
            "`{need}` in `needs.programs` runs whatever version of {package} is the newest one at that \
             time, so nobody knows what the user says yes to. Name one, such as {example}."
        )
    })
}

/// The package that a command line gets from the internet, if it doesn't say which version. And how to say it.
fn without_version(words: &[String]) -> Option<(String, String)> {
    let words = unwrapped(words);
    let (start, shelf, sign) = FETCHING.iter().find(|(start, ..)| {
        let mut start = start.split(' ').enumerate();
        start.all(|(at, word)| words.get(at).is_some_and(|it| it == word))
    })?;
    let mut more = words.iter().skip(start.split(' ').count());
    let mut packages = Vec::new();
    while let Some(word) = more.next() {
        let (option, value) = match word.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (word.as_str(), None),
        };
        let mut value = || value.or_else(|| more.next().map(String::as_str));
        if ONLY_LOCAL.contains(&option) {
            return None;
        } else if shelf.packages().contains(&option) {
            packages.extend(value().map(|package| (package, shelf.sign())));
        } else if shelf.values().contains(&option) {
            value();
        } else if !word.starts_with('-') {
            if packages.is_empty() {
                packages.push((word, *sign));
            }
            // The rest is for the program in the package, whatever it looks like.
            break;
        }
    }
    let (package, sign) = packages.into_iter().find(|(it, _)| !shelf.is_exact(it))?;
    let last = package.rfind('/').map_or(0, |at| at + 1);
    let end = package[last..].find(['@', '#', '=', '<', '>', '~', '!']);
    let name = &package[..end.map_or(package.len(), |end| last + end)];
    let example = match is_address(package) {
        true if *shelf == Shelf::Npm => format!("`{name}#0a1b2c3` with a commit"),
        true => format!("`{name}@0a1b2c3` with a commit"),
        false => format!("`{name}{sign}1.2.3`"),
    };
    Some((name.to_owned(), example))
}

impl Shelf {
    /// Options with a package after them.
    fn packages(self) -> &'static [&'static str] {
        match self {
            Self::Npm => &["--package", "-p"],
            Self::Python => &["--from", "--spec"],
        }
    }

    /// What comes before the version of a package in such an option.
    fn sign(self) -> &'static str {
        match self {
            Self::Npm => "@",
            Self::Python => "==",
        }
    }

    /// Options with something else after them.
    fn values(self) -> &'static [&'static str] {
        match self {
            Self::Npm => &["--registry", "--cache", "--prefix", "--workspace", "-w"],
            Self::Python => &[
                "--python",
                "-p",
                "--with",
                "-w",
                "--index",
                "--default-index",
                "--index-url",
                "-i",
                "--extra-index-url",
                "--directory",
                "--project",
                "--pip-args",
            ],
        }
    }

    /// Whether it's always the same that comes from there. With npm, `name@1` is the newest one that begins
    /// like this, but for Python, it's a whole version.
    fn is_exact(self, package: &str) -> bool {
        // A folder or a file of this device, as in `node server.js`.
        if package.starts_with(['.', '/', '\\', '~']) || package.get(1..2) == Some(":") {
            return true;
        }
        let after = |sign| package.rsplit_once(sign).map(|(_, version)| version);
        let version = after("==").or_else(|| after("#")).or_else(|| after("@"));
        let Some(version) = version else {
            return false;
        };
        let (version, least) = match (is_address(package), self) {
            (true, _) if is_commit(version) => return true,
            (true, _) => (version.trim_start_matches('v'), 3),
            (false, Self::Npm) => (version, 3),
            (false, Self::Python) => (version, 1),
        };
        let is_fine = |char: char| char.is_ascii_alphanumeric() || "-.+_!".contains(char);
        let is_number = |part: &&str| part.starts_with(|char: char| char.is_ascii_digit());
        let numbers = version.split(['-', '+']).next().unwrap_or_default();
        let numbers = numbers.split('.').take_while(is_number).count();
        version.chars().all(is_fine) && numbers >= least
    }
}

/// `github:somebody/server` or `git+https://...`, but not `@somebody/server`.
fn is_address(package: &str) -> bool {
    package.contains(':') || (package.contains('/') && !package.starts_with('@'))
}

fn is_commit(version: &str) -> bool {
    version.len() >= 7 && version.chars().all(|char| char.is_ascii_hexdigit())
}

/// What's started in the end. Many people have `cmd /c npx ...`, because not everything can start `npx` on
/// Windows.
fn unwrapped(words: &[String]) -> Vec<String> {
    let Some((first, rest)) = words.split_first() else {
        return Vec::new();
    };
    let first = first.to_ascii_lowercase();
    let endings = [".exe", ".cmd", ".bat"];
    let name = endings.iter().find_map(|ending| first.strip_suffix(ending));
    let name = name.unwrap_or(&first);
    let option = match name {
        "cmd" => '/',
        "sh" | "bash" | "zsh" | "powershell" | "pwsh" => '-',
        _ => return [&[name.to_owned()], rest].concat(),
    };
    let inner = rest.iter().skip_while(|word| word.starts_with(option));
    let inner = inner.flat_map(|word| word.split_whitespace());
    let inner: Vec<String> = inner.map(ToOwned::to_owned).collect();
    unwrapped(&inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables(variables: &[(&str, &str)]) -> BTreeMap<String, String> {
        let variables = variables.iter();
        let variables = variables.map(|(name, value)| (name.to_string(), value.to_string()));
        variables.collect()
    }

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn there_is_one_way_to_write_a_command_line() {
        for (more, run, expected) in [
            ("", "git|status|--short", "git status --short"),
            ("", "git", "git"),
            ("", "npx|-y|@a/b@1.2.3", "npx -y @a/b@1.2.3"),
            ("", "a||b c|*", "a \"\" \"b c\" *"),
            ("B=2|A=x y", "node|s.js", "\"A=x y\" B=2 node s.js"),
        ] {
            let more: Vec<_> = more
                .split('|')
                .filter_map(|it| it.split_once('='))
                .collect();
            let run: Vec<&str> = run.split('|').collect();
            let line = command_line(&variables(&more), run[0], &words(&run[1..]));
            assert_eq!(line.as_deref(), Some(expected));
            assert_eq!(read(expected).unwrap().len(), more.len() + run.len());
            assert_eq!(read_program(expected).unwrap(), run);
            assert_eq!(program_of(expected), run[0]);
        }
        for strange in ["a\"b", "a`b", "a\nb", "a\u{202e}b"] {
            let line = command_line(&variables(&[]), "echo", &words(&[strange]));
            assert_eq!(line, None);
        }
        for other in [
            "git  status",
            " git status",
            "git status ",
            "git \"status\"",
            "a \"b",
            "a \"b\"c",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }

    #[test]
    fn a_command_line_allows_nothing_else() {
        let needs = ["npm run build", "A=1 npm test", "git"].map(|name| Need {
            name: name.into(),
            why: String::new(),
        });
        let allows = |more: &[(&str, &str)], program: &str, arguments: &[&str]| {
            let need = allowing(&needs, &variables(more), program, &words(arguments));
            need.map(|need| need.name.as_str())
        };
        assert_eq!(allows(&[], "git", &["push"]), Some("git"));
        assert_eq!(allows(&[("A", "1")], "git", &["\"\n"]), Some("git"));
        assert_eq!(allows(&[], "npm", &["run", "build"]), Some("npm run build"));
        assert_eq!(
            allows(&[("A", "1")], "npm", &["test"]),
            Some("A=1 npm test")
        );
        assert_eq!(allows(&[], "npm", &["test"]), None);
        assert_eq!(allows(&[], "npm", &["run build"]), None);
        assert_eq!(allows(&[], "npm", &["run", "build", "x"]), None);
        assert_eq!(allows(&[("A", "1")], "npm", &["run", "build"]), None);
        assert_eq!(allows(&[], "npm run build", &[]), None);
    }

    #[test]
    fn the_user_can_read_what_runs() {
        for need in [
            "git",
            "g++-13.2",
            "git status --short",
            "LEVEL=debug node server.js",
            "npx -y @playwright/mcp@0.0.88 --headless",
            "npx -y --package=typescript@5.9.3 tsc",
            "npx -y -p typescript@6.0.0-beta.1 tsc",
            "npx -y --registry https://npm.example server@1.2.3 --offline",
            "npx -y @a/server@1.2.3 postgresql://ada@10.0.0.5/shop",
            "npm exec -- cowsay@1.6.0 --package=x",
            "npx --no-install tsc",
            "cmd /c npx -y server@1.2.3",
            "cmd /c build.cmd npx",
            "uvx --python 3.13 mcp-server-git@2026.1.14",
            "uvx mcp-server-git@2026.1",
            "uvx --from mcp-server-git[all]==2026.1 mcp-server-git",
            "uvx --from git+https://github.com/ada/server@0a1b2c3 server",
            "uvx --from git+https://github.com/ada/server@v1.2.3 server",
            "npx -y github:ada/server#0a1b2c3d",
            "npx -y ./server",
            "uvx --from C:\\server server",
            "pipx run cowsay==6.1",
            "npm run build",
        ] {
            assert_eq!(problem(need), None);
        }
        for (need, expected) in [
            ("", "isn't the name of a program"),
            ("./git", "isn't the name of a program"),
            ("-git", "isn't the name of a program"),
            ("gít", "isn't the name of a program"),
            ("`git`", "isn't the name of a program"),
            ("git.\nThe\nrest", "isn't the name of a program"),
            ("git status `x`", "isn't a command line"),
            ("git  status", "isn't a command line"),
            ("C:/git.exe status", "isn't a command line"),
            ("A=1", "isn't a command line"),
            ("1=A node", "isn't a command line"),
            ("npx -y @playwright/mcp", "`@playwright/mcp@1.2.3`"),
            ("A=1 npx -y cowsay@latest --port=80", "the newest one"),
            ("uvx mcp-server-git", "`mcp-server-git@1.2.3`"),
            ("npm exec cowsay", "`cowsay@1.2.3`"),
            ("pipx run cowsay", "`cowsay==1.2.3`"),
            // Only the package itself can say it.
            (
                "npx -y @a/server postgresql://ada@10.0.0.5/shop",
                "`@a/server@1.2.3`",
            ),
            ("npx -y server port=80", "`server@1.2.3`"),
            ("npx -y server --offline", "`server@1.2.3`"),
            ("npx -p typescript tsc@5.9.3", "`typescript@1.2.3`"),
            ("npx -p a@1.2.3 --package b a", "`b@1.2.3`"),
            ("uvx --python 3.13 mcp-server-git", "`mcp-server-git@1.2.3`"),
            // Neither of these is one version.
            ("npx -y @a/server@latest", "`@a/server@1.2.3`"),
            ("npx -y server@1", "`server@1.2.3`"),
            ("npx -y server@1.2.x", "`server@1.2.3`"),
            ("uvx --from git>=1.2 git", "`git==1.2.3`"),
            ("uvx --from=git==1.* git", "`git==1.2.3`"),
            (
                "uvx --from git+https://ada@10.0.0.5/server server",
                "`git+https://ada@10.0.0.5/server@0a1b2c3` with a commit",
            ),
            (
                "uvx --from git+https://github.com/ada/server@main server",
                "`git+https://github.com/ada/server@0a1b2c3` with a commit",
            ),
            ("npx -y ada/server#v1", "`ada/server#0a1b2c3` with a commit"),
            // It can be written in other ways, too.
            ("npx.cmd -y server", "`server@1.2.3`"),
            ("cmd /d /c npx -y server", "`server@1.2.3`"),
            ("bash -lc \"npx -y server\"", "`server@1.2.3`"),
            ("cmd /c bash -c \"uvx server\"", "`server@1.2.3`"),
        ] {
            let found = problem(need).unwrap_or_default();
            assert!(found.contains(expected), "{need}: {found}");
        }
        assert!(problem(&format!("git {}", "a".repeat(LONGEST))).is_some());
    }
}
