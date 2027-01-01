//! What has failed in a command although it has ended well as a whole.
//!
//! Shells go on after a failure, and in the end only the last exit code counts. An agent that only sees that one
//! takes `pytest; ls` for a success. So the result of a command names the checks that have failed in there, and the
//! scripts: if `python x.py` ends with anything else than 0, it's nearly always an error that nobody has caught. For
//! all other programs it can be an answer, as for `rg`, and then nobody would read that line any more.

use super::{DEEPEST, INTERRUPTED, Run, shown, started_by, tool};
use crate::irreversible::{code_behind, is_interpreter};

/// A script that has run in a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    /// As people write it, such as `python x.py`.
    pub name: String,
    /// `None` if somebody has ended it, or if nobody knows.
    pub code: Option<i32>,
}

/// More of them would only be a long line.
const MOST: usize = 3;

/// What to call the script that a program runs: `python x.py`, or `python -c` if the code is one of its arguments.
/// It's `None` for modules and packages, such as `python -m pip` or what's in `node_modules`. Those are programs of
/// others, and some of them answer with their exit code. So do scripts for a shell, with the one of their last
/// command.
pub fn script(line: &[String]) -> Option<String> {
    find(line, None, DEEPEST)
}

/// `above` is the program that has started this one.
fn find(line: &[String], above: Option<(&str, &[String])>, left: usize) -> Option<String> {
    /// They only look for mistakes in files.
    const MODULES: [&str; 2] = ["py_compile", "compileall"];
    let (program, arguments) = line.split_first()?;
    let name = tool(program);
    if is_source(program) || MODULES.contains(&&*name) {
        let (name, arguments) = above.unwrap_or((&name, arguments));
        return Some(shown(name, arguments));
    }
    match started_by(&name, arguments) {
        Some(next) => find(&next, Some((&name, arguments)), left.checked_sub(1)?),
        None => Some(shown(&name, &without_code(&name, arguments)?)),
    }
}

/// Whether that's a file with source code, and not one of a package that somebody has installed.
fn is_source(program: &str) -> bool {
    const ENDS: &str = ".py .js .mjs .cjs .jsx .ts .mts .cts .tsx .rb .pl .php";
    const PACKAGES: [&str; 2] = ["node_modules/", "site-packages/"];
    let path = program.replace('\\', "/").to_lowercase();
    ENDS.split(' ').any(|end| path.ends_with(end)) && !PACKAGES.iter().any(|it| path.contains(it))
}

/// The arguments of an interpreter that gets its code through them or through its input. `None` for any other
/// program, and if it only says something about itself.
fn without_code(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    if !is_interpreter(name) {
        return None;
    }
    let mut own = Vec::new();
    for argument in arguments {
        if let Some(code) = code_behind(name, argument) {
            own.push(argument[..argument.len() - code.len()].to_owned());
            break;
        }
        if ["--version", "--help", "-V", "-v", "-h"].contains(&&**argument) {
            return None;
        }
        own.push(argument.clone());
    }
    Some(own)
}

/// Whether somebody has ended a script with this exit code, and it hasn't failed itself: `Stop-Process`, Ctrl+C, or
/// `timeout` and signals in bash. Servers mostly end like that.
pub fn is_from_outside(code: i32) -> bool {
    const OF_BASH: [i32; 4] = [124, 130, 137, 143];
    code == -1 || code == INTERRUPTED || OF_BASH.contains(&code)
}

/// What to say about those that have failed, for example "`pytest` in there ended with 1, and `python -` with 2".
/// `None` if there are none. `show` writes an exit code.
pub fn words(checks: &[Run], scripts: &[Script], show: impl Fn(i32) -> String) -> Option<String> {
    let checks = checks.iter().map(|it| (&*it.name, it.code));
    let scripts = scripts.iter().map(|it| (&*it.name, it.code));
    let all: Vec<_> = checks.chain(scripts).collect();
    let mut failed = Vec::<(&str, i32, usize)>::new();
    for (name, code) in &all {
        let Some(code) = code.filter(|code| *code != 0) else {
            continue;
        };
        match failed.iter_mut().find(|it| (it.0, it.1) == (*name, code)) {
            Some((.., count)) => *count += 1,
            None => failed.push((name, code, 1)),
        }
    }
    let how_often = |name: &str, count| {
        let same: Vec<_> = all.iter().filter(|(it, _)| *it == name).collect();
        let all_are_known = same.iter().all(|(_, code)| code.is_some());
        match same.len() {
            total @ 2.. if all_are_known => format!(" in {count} of {total} runs"),
            _ => String::new(),
        }
    };
    let mut parts = Vec::new();
    for (name, code, count) in failed.iter().take(MOST) {
        let there = if parts.is_empty() {
            " in there ended"
        } else {
            ""
        };
        let (code, how_often) = (show(*code), how_often(name, *count));
        parts.push(format!("`{name}`{there} with {code}{how_often}"));
    }
    if failed.len() > MOST {
        parts.push(format!("{} more failed", failed.len() - MOST));
    }
    let last = parts.pop()?;
    Some(match parts.is_empty() {
        true => last,
        false => format!("{}, and {last}", parts.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::{super::tests::line, *};

    #[test]
    fn scripts_are_called_like_people_write_them() {
        let node = r"C:\Program Files\nodejs\node.exe";
        let in_npm = r"C:\Program Files\nodejs\node_modules\npm\bin\npx-cli.js";
        for (line, expected) in [
            (line("python x.py --all"), "python x.py --all"),
            (
                line(r"C:\py\python3.12.exe -X utf8 a\x.py"),
                r"python -X utf8 a\x.py",
            ),
            (line("py -3 x.py"), "python -3 x.py"),
            (line("python -"), "python -"),
            (line("python"), "python"),
            (line("python - a b"), "python - a b"),
            (line("python -c print(1) --version"), "python -c"),
            (line("python -uc print(1)"), "python -uc"),
            (line("python manage.py migrate"), "python manage.py migrate"),
            (
                line("python -m py_compile x.py"),
                "python -m py_compile x.py",
            ),
            (line("node x.js"), "node x.js"),
            (line("node -e 1/0"), "node -e"),
            (line("node --input-type=module"), "node --input-type=module"),
            (line("node --check x.mjs"), "node --check x.mjs"),
            (line("perl -ne'die' x"), "perl -ne"),
            (line("ruby -I lib x.rb"), "ruby -I lib x.rb"),
            (line("deno run -A x.ts"), "deno run -A x.ts"),
            (line("bun x.ts"), "bun x.ts"),
            (line("uv run x.py"), "uv run x.py"),
            (line("uv run --with x python -"), "python -"),
            (line("env A=1 python x.py"), "python x.py"),
            (line("./x.py a"), "x.py a"),
            (
                line(r"C:\x\cmd.exe /c D:\shims\python.bat x.py"),
                "python x.py",
            ),
            (
                [node, in_npm, "tsx", "x.ts"].map(str::to_owned).to_vec(),
                "tsx x.ts",
            ),
        ] {
            assert_eq!(script(&line).as_deref(), Some(expected), "{line:?}");
        }
    }

    /// For these, another exit code than 0 can be an answer, or they belong to somebody else.
    #[test]
    fn all_others_arent_scripts() {
        for other in [
            "rg a",
            "git diff --quiet",
            "findstr a b",
            "python --version",
            "node -v",
            "python -m pip show a",
            "python -m json.tool a.json",
            "python -m http.server",
            r"python C:\py\Scripts\pip.exe show a",
            r"node C:\n\node_modules\npm\bin\npm-cli.js outdated",
            "node node_modules/http-server/bin/http-server.js",
            "npm run gen",
            "npm start",
            "bash x.sh",
            "./build.sh",
            "pwsh -File x.ps1",
            r"C:\x\cmd.exe /d /s /c python x.py",
            "cargo run",
            "echo python x.py",
            "cat x.py",
            "",
        ] {
            assert_eq!(script(&line(other)), None, "{other}");
        }
    }

    #[test]
    fn a_line_says_what_has_failed() {
        let words = |all: &[(&str, Option<i32>)]| {
            let scripts = all.iter().map(|(name, code)| Script {
                name: (*name).to_owned(),
                code: *code,
            });
            let scripts: Vec<_> = scripts.collect();
            super::words(&[], &scripts, |code| code.to_string())
        };
        let (fine, one, two) = (Some(0), Some(1), Some(2));
        assert_eq!(words(&[("a", fine), ("b", None)]), None);
        for (all, expected) in [
            (vec![("a", fine), ("b", one)], "`b` in there ended with 1"),
            (
                vec![("a", two), ("b", one)],
                "`a` in there ended with 2, and `b` with 1",
            ),
            (
                vec![("a", one), ("b", one), ("c", one)],
                "`a` in there ended with 1, `b` with 1, and `c` with 1",
            ),
            (
                vec![("a", one), ("b", one), ("c", one), ("d", one), ("e", two)],
                "`a` in there ended with 1, `b` with 1, `c` with 1, and 2 more failed",
            ),
            (
                vec![("a", fine), ("a", one), ("a", fine)],
                "`a` in there ended with 1 in 1 of 3 runs",
            ),
            (
                vec![("a", one), ("a", two), ("b", one), ("a", one)],
                "`a` in there ended with 1 in 2 of 3 runs, `a` with 2 in 1 of 3 runs, and `b` with 1",
            ),
            // Nobody knows how the other one has ended.
            (vec![("a", None), ("a", one)], "`a` in there ended with 1"),
        ] {
            assert_eq!(words(&all).as_deref(), Some(expected), "{all:?}");
        }
    }
}
