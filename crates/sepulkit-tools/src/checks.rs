//! Recognises programs that check something: tests, lints and builds.
//!
//! What counts is a list of programs, by the words that they start with. Nobody knows all of them. So whoever uses
//! this can say that a check has run, but never that there was none.

use std::{path::Path, slice, time::SystemTime};

use sepulkit_core::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    irreversible::{Language, find_option, inner, name, words},
    process::{self, Interest, Programs},
};

mod count;
mod failed;
mod text;

pub(crate) use count::tests as count_tests;
pub(crate) use failed::{Script, words as what_has_failed};
pub use text::About;
pub(crate) use text::End;

/// A program that checks something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// As people write it, such as `cargo test -p core`.
    pub name: String,
    /// Whether it runs the code, and doesn't only look at it or build it.
    pub is_test: bool,
    /// Whether it only starts others, as `npm test` or `make` do. If one of those is a check, this one doesn't
    /// count.
    pub is_runner: bool,
}

/// How a check has gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// See [`Check::name`].
    pub name: String,
    #[serde(default)]
    pub is_test: bool,
    /// Where it was started. `None` if nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// If only the command is known that it was in, it's the time of that.
    pub begun: Timestamp,
    pub ended: Timestamp,
    /// Its exit code. `None` if it was stopped, or if nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// Before it was through.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub was_stopped: bool,
    /// How many tests have run, if it says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u64>,
}

/// What a command has run.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    pub checks: Vec<Run>,
    /// Only those that the shell itself has started. Whatever others start is up to them.
    pub scripts: Vec<Script>,
}

/// The checks and scripts among the programs of a command that has ended just now. For `was_cut`, see
/// [`About::was_cut`]. If Windows has left out some, `named` are the checks that its text [names](About::runs).
pub(crate) fn seen(
    programs: &Programs,
    about: &About,
    was_cut: bool,
    named: impl FnOnce() -> Vec<Run>,
) -> Seen {
    let now: Timestamp = SystemTime::now().into();
    let all = &programs.all;
    // What's known about the checks in each of them: whether there are any, and whether one has failed.
    let mut inside = vec![(false, false); all.len()];
    let (mut runs, mut scripts) = (Vec::new(), Vec::new());
    for (at, program) in all.iter().enumerate().rev() {
        let (has_some, some_have_failed) = inside[at];
        let code = program.ended.map(|(_, code)| code);
        let was_stopped = code.is_none_or(|code| is_stopped(code, was_cut));
        // If nobody has read the rest, it may have failed because of that.
        let code = code.filter(|code| !was_stopped && (*code == 0 || !was_cut));
        let check = check(&program.line);
        let has_failed = check.is_some() && code.is_some_and(|code| code != 0);
        if let Some(above) = program.within.filter(|above| *above < at) {
            inside[above].0 |= check.is_some() || has_some;
            inside[above].1 |= has_failed || some_have_failed;
        }
        let Some(check) = check else {
            // If a check in there has failed, that says it all.
            if !some_have_failed && let Some(name) = failed::script(&program.line) {
                scripts.push(Script {
                    name,
                    code: code
                        .filter(|code| !about.ends_others() && !failed::is_from_outside(*code)),
                });
            }
            continue;
        };
        // Whoever only starts others is no check of its own, unless something else in there has failed.
        if has_some && (some_have_failed || !has_failed) {
            continue;
        }
        let folder = program.folder.as_ref();
        runs.push(Run {
            name: check.name,
            is_test: check.is_test,
            folder: folder.map(|folder| folder.to_string_lossy().into_owned()),
            begun: program.begun.into(),
            ended: program.ended.map_or(now, |(at, _)| at.into()),
            code,
            was_stopped,
            tests: None,
        });
    }
    runs.reverse();
    scripts.reverse();
    if programs.has_gaps {
        // Those from the Store run somewhere else at first.
        let program = |name: &str| name.split(' ').next().map(str::to_owned);
        let known = all.iter().filter_map(|it| check(&it.line));
        let known: Vec<_> = known.map(|check| program(&check.name)).collect();
        let is_new = |run: &Run| !known.contains(&program(&run.name));
        runs.extend(named().into_iter().filter(is_new));
    }
    Seen {
        checks: runs,
        scripts,
    }
}

/// The exit code of a program on Windows that somebody has ended with Ctrl+C, or by closing its window.
const INTERRUPTED: i32 = 0xc000_013a_u32.cast_signed();

/// Whether that's the exit code of a program on Windows that somebody has ended. `was_cut`: before version 7.7,
/// PowerShell ends those before `Select-Object -First` in that way.
fn is_stopped(code: i32, was_cut: bool) -> bool {
    code == INTERRUPTED || code == -1 && was_cut
}

/// Each line is a program and the words that it has to begin with. Options can be anywhere.
const TESTS: &str = "\
    cargo test
    cargo t
    cargo nextest run
    cargo nextest r
    cargo miri test
    cargo miri nextest
    cargo llvm-cov
    cargo tarpaulin
    cargo mutants
    vitest
    jest
    mocha
    ava
    tap
    uvu
    cypress run
    playwright test
    wdio
    karma start
    ng test
    ng e2e
    react-scripts test
    vue-cli-service test:unit
    node --test
    bun test
    deno test
    stryker run
    pytest
    py.test
    unittest
    nose2
    behave
    coverage run
    manage.py test
    go test
    gotestsum
    ginkgo
    dotnet test
    dotnet vstest
    vstest.console
    nunit3-console
    xunit.console
    ctest
    meson test
    bazel test
    bazelisk test
    buck2 test
    swift test
    rspec
    minitest
    rails test
    cucumber
    phpunit
    pest
    artisan test
    codecept run
    prove
    mix test
    rebar3 eunit
    rebar3 ct
    sbt test
    lein test
    flutter test
    dart test
    busted
    bats
    zig test
    stack test
    cabal test
    elm-test
    forge test
    hardhat test
    anchor test";

const OTHERS: &str = "\
    cargo clippy
    cargo check
    cargo c
    cargo build
    cargo b
    cargo doc
    cargo fmt --check
    cargo deny check
    cargo audit
    cargo machete
    cargo semver-checks
    cargo hack check
    cargo hack clippy
    rustfmt --check
    tsc
    tsgo
    vue-tsc
    svelte-check
    astro check
    astro build
    eslint
    oxlint
    biome check
    biome ci
    biome lint
    prettier --check
    prettier -c
    oxfmt --check
    dprint check
    stylelint
    standard
    xo
    knip
    publint
    attw
    next build
    next lint
    nuxt build
    vite build
    webpack
    rollup
    tsup
    tsdown
    ng build
    ng lint
    react-scripts build
    vue-cli-service build
    vue-cli-service lint
    deno check
    deno lint
    deno fmt --check
    ruff check
    ruff format --check
    ruff format --diff
    black --check
    isort --check
    isort --check-only
    mypy
    dmypy run
    pyright
    basedpyright
    ty check
    pyrefly check
    pyre check
    flake8
    pylint
    bandit
    pre-commit run
    prek run
    manage.py check
    go vet
    go build
    staticcheck
    golangci-lint run
    dotnet build
    dotnet publish
    dotnet format --verify-no-changes
    msbuild
    bazel build
    bazelisk build
    swift build
    xcodebuild
    swiftlint
    rubocop
    standardrb
    brakeman
    srb tc
    phpstan
    psalm
    phpcs
    pint --test
    shellcheck
    shfmt -d
    hadolint
    yamllint
    actionlint
    zizmor
    markdownlint
    markdownlint-cli2
    ktlint
    detekt
    clang-tidy
    cppcheck
    terraform validate
    terraform fmt -check
    tofu validate
    tflint
    helm lint
    kubeconform
    buf lint
    buf build
    sqlfluff lint
    mix compile
    mix credo
    mix dialyzer
    mix format --check-formatted
    flutter analyze
    dart analyze
    zig build
    stack build
    cabal build
    forge build";

/// They start what somebody has written down for the project, by its name.
const RUNNERS: &str = "npm pnpm yarn bun make gmake mingw32-make nmake just task rake composer invoke inv poe \
     turbo nx lerna moon wireit gulp grunt ant mage mise tox nox hatch pdm gradle gradlew mvn mvnw mvnd cmake \
     ninja cargo deno";

/// Java only gets the name of a class.
const CLASSES: [(&str, &str); 3] = [
    ("org.gradle.wrapper.GradleWrapperMain", "gradlew"),
    ("org.gradle.launcher.GradleMain", "gradle"),
    ("org.codehaus.plexus.classworlds.launcher.Launcher", "mvn"),
];

/// With one of these, a program only says something about itself, or it changes what it has found.
const NO_CHECK: &str = "--help -h --version --list --list-tests --listtests --collect-only --co --fixtures \
     --markers --show-only --showconfig --show-config --print-config --dry-run --init --fix --write --watch \
     --watchall --apply --autocorrect --autocorrect-all --update-baseline --generate-baseline";

/// Nobody needs more of a command than this to know it again.
const LONGEST_NAME: usize = 100;

/// How many programs can only be there to start the next one. Nobody nests more of them.
const DEEPEST: usize = 8;

/// Whether a program should be followed while a command runs.
pub(crate) fn interest(line: &[String]) -> Option<Interest> {
    // A build server is there already when the next command comes, and then nobody sees what it starts. So only
    // whoever asks it counts. Otherwise, the same check would have two names.
    if process::server(Path::new(line.first()?), || Some(line.to_vec())).is_some() {
        return Some(Interest::Neither);
    }
    match check(line) {
        Some(check) if check.is_runner => Some(Interest::Both),
        Some(_) => Some(Interest::Itself),
        None => failed::script(line).map(|_| Interest::OfShell),
    }
}

/// What this program checks, if it's known. The first word is the program, also with its folder.
pub fn check(line: &[String]) -> Option<Check> {
    let mut line = line.to_vec();
    for _ in 0..DEEPEST {
        let (program, arguments) = line.split_first()?;
        let name = tool(program);
        if let Some(check) = of(&name, arguments) {
            return Some(check);
        }
        let next = started_by(&name, arguments)?;
        if let Some(script) = next.first().filter(|_| has_scripts(&name)) {
            // `yarn lint` is one of the project's own.
            let is_program = check(&next).is_some();
            if !is_program && let Some(is_test) = is_about_checking(&[script]) {
                return Some(Check {
                    name: shown(&name, arguments),
                    is_test,
                    is_runner: true,
                });
            }
        }
        line = next;
    }
    None
}

/// Package managers that take the name of a script without `run`.
fn has_scripts(name: &str) -> bool {
    ["pnpm", "yarn", "bun"].contains(&name)
}

/// What a program starts, if that's all it does.
fn started_by(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    match name {
        "java" => CLASSES.iter().find_map(|(class, tool)| {
            let at = arguments.iter().position(|it| it == class)?;
            Some([&[(*tool).to_owned()], &arguments[at + 1..]].concat())
        }),
        // A batch file. Anything else is a script of its own, and what that starts comes later.
        "cmd" => {
            let at = arguments.iter().position(|it| is_run(it))?;
            let line = arguments.get(at + 1..)?;
            let program = line.first()?.to_ascii_lowercase();
            let is_file = [".bat", ".cmd"].iter().any(|end| program.ends_with(end));
            is_file.then(|| line.to_vec())
        }
        _ => inner(name, arguments),
    }
}

/// Whether a command for `cmd` follows.
pub fn is_run(option: &str) -> bool {
    option.eq_ignore_ascii_case("/c")
}

/// The name of a program without its folder. Programs for Node.js are files of their packages:
/// `node_modules/typescript/bin/tsc`.
fn tool(program: &str) -> String {
    let path = program.replace('\\', "/");
    let Some((_, file)) = path.rsplit_once("node_modules/") else {
        let name = name(program, Language::Bash);
        return name.strip_suffix(".ps1").unwrap_or(&name).to_owned();
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    let package = match parts[..] {
        ["@playwright", "test", ..] => "playwright",
        [scope, package, ..] if scope.starts_with('@') => package,
        [package, ..] => package,
        [] => "",
    };
    let file = parts.last().copied().unwrap_or_default();
    let file = file.split('.').next().unwrap_or_default();
    match file {
        "cli" | "index" | "main" | "bin" | "run" | "entrypoint" => package.into(),
        file => file.trim_end_matches("-cli").into(),
    }
}

fn of(name: &str, arguments: &[String]) -> Option<Check> {
    if is_no_check(name, arguments) {
        return None;
    }
    let words = words(name, arguments);
    let is_in = |list: &str| {
        list.lines().any(|line| {
            let mut wanted = line.split_whitespace();
            wanted.next() == Some(name) && {
                let (options, wanted): (Vec<&str>, Vec<&str>) =
                    wanted.partition(|it| it.starts_with('-'));
                words.starts_with(&wanted)
                    && options
                        .iter()
                        .all(|option| find_option(arguments, option).is_some())
            }
        })
    };
    let check = |is_test, is_runner| {
        Some(Check {
            name: shown(name, arguments),
            is_test,
            is_runner,
        })
    };
    if is_in(TESTS) {
        // It only builds them.
        let runs = find_option(arguments, "--no-run").is_none();
        return check(runs, false);
    }
    if is_in(OTHERS) {
        return check(false, false);
    }
    if !RUNNERS.split_whitespace().any(|it| it == name) {
        return None;
    }
    let of_project: &[&str] = match (name, &words[..]) {
        ("npm" | "pnpm" | "yarn" | "bun", words) => match words {
            [] => return None,
            ["exec" | "dlx" | "x", ..] => return None,
            ["test" | "t" | "tst", ..] => &["test"],
            ["run" | "run-script" | "rum" | "urn", script, ..] => slice::from_ref(script),
            // Each of them can be the script or belong to what comes before it.
            ["recursive" | "workspace" | "workspaces", rest @ ..] => rest,
            _ => return None,
        },
        ("cargo", ["xtask" | "make", rest @ ..]) | ("deno", ["task", rest @ ..]) => rest,
        ("cargo" | "deno", _) => return None,
        ("cmake", _) if find_option(arguments, "--build").is_none() => return None,
        ("turbo" | "nx" | "lerna" | "moon" | "mise" | "hatch" | "pdm", ["run", rest @ ..]) => rest,
        // Without a name, they build or test the whole project.
        ("make" | "gmake" | "mingw32-make" | "ninja" | "cmake" | "gradle" | "gradlew", []) => {
            return check(false, true);
        }
        ("tox" | "nox", _) => return check(true, true),
        (_, rest) => rest,
    };
    let is_test = is_about_checking(of_project);
    let is_test = is_test.or_else(|| (name == "cmake" || name == "ninja").then_some(false))?;
    check(is_test, true)
}

/// Whether the name of a script says that it checks something, and if so, whether that's a test.
fn is_about_checking(names: &[&str]) -> Option<bool> {
    const TESTS: &str = "test tests testing unittest unittests spec specs e2e unit integration pytest jest vitest \
         playwright cypress";
    const OTHERS: &str = "lint lints linting eslint check checks checking typecheck types typing tsc clippy mypy \
         ruff verify validate build compile package assemble";
    // They go on for ever, or they change something.
    const NEVER: &str =
        "watch dev serve start fix update clean install setup write open publish deploy";
    let has = |name: &str, list: &str| {
        let mut wanted = list.split_whitespace();
        let parts = parts(name);
        wanted.any(|it| parts.iter().any(|part| it.eq_ignore_ascii_case(part)))
    };
    let names = || names.iter().filter(|name| !has(name, NEVER));
    if names().any(|name| has(name, TESTS)) {
        return Some(true);
    }
    names().any(|name| has(name, OTHERS)).then_some(false)
}

/// The words in a name such as `test:unit`, `run_tests` or `testDebugUnitTest`.
fn parts(name: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in name.split(|char: char| !char.is_alphanumeric()) {
        let mut start = 0;
        let mut was_small = false;
        for (at, char) in part.char_indices() {
            if char.is_uppercase() && was_small {
                parts.push(&part[start..at]);
                start = at;
            }
            was_small = char.is_lowercase();
        }
        parts.push(&part[start..]);
    }
    parts
}

fn is_no_check(name: &str, arguments: &[String]) -> bool {
    /// With these, `-v` alone is no question about their version. They say more then.
    const TALKATIVE: &str = "pytest py.test unittest nose2 behave prove busted ginkgo tox nox ninja just mypy flake8 \
         pylint bandit";
    let is_about_version = match arguments {
        [only] => match &**only {
            "-v" => !TALKATIVE.split_whitespace().any(|it| it == name),
            "-V" => name != "ctest",
            only => ["version", "help"].contains(&only),
        },
        _ => false,
    };
    let only_lists = match name {
        "ctest" => find_option(arguments, "-N").is_some(),
        "make" | "gmake" | "just" | "ninja" => find_option(arguments, "-n").is_some(),
        "prettier" | "tsc" => find_option(arguments, "-w").is_some(),
        "dotnet" => arguments.iter().any(|it| it == "-t"),
        "go" => arguments.iter().any(|it| it == "-list"),
        "vitest" => {
            let verb = words(name, arguments).first().copied();
            verb.is_some_and(|verb| ["watch", "dev", "list", "init", "bench"].contains(&verb))
        }
        _ => false,
    };
    let is_it = |argument: &String| {
        let (option, value) = argument.split_once('=').unwrap_or((argument, ""));
        let mut known = NO_CHECK.split_whitespace();
        value != "false" && known.any(|it| it.eq_ignore_ascii_case(option))
    };
    is_about_version || only_lists || arguments.iter().any(is_it)
}

/// Like people write it. It's shown between backticks, so there can't be any in it.
fn shown(name: &str, arguments: &[String]) -> String {
    let program = match name {
        "unittest" => "python -m unittest",
        name => name,
    };
    let mut line = program.to_owned();
    for argument in arguments {
        line.push(' ');
        match argument.is_empty() || argument.contains(char::is_whitespace) {
            true => line.extend(["\"", argument, "\""]),
            false => line.push_str(argument),
        }
    }
    cut(&in_one_line(&line), LONGEST_NAME)
}

fn in_one_line(text: &str) -> String {
    let text = text.replace(|char: char| char.is_control(), " ");
    text.replace('`', "'")
}

fn cut(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Program;

    pub fn line(text: &str) -> Vec<String> {
        text.split(' ').map(ToString::to_string).collect()
    }

    /// As `name`, with `!` if it's a test and `>` if it may only start others.
    fn about(line: &[String]) -> Option<String> {
        check(line).map(|it| {
            let test = if it.is_test { "!" } else { "" };
            let runner = if it.is_runner { ">" } else { "" };
            format!("{test}{runner}{}", it.name)
        })
    }

    #[test]
    fn checks_are_recognised_by_their_first_words() {
        for (text, expected) in [
            ("cargo test -p core", "!cargo test -p core"),
            ("/usr/bin/cargo +nightly test", "!cargo +nightly test"),
            (r"C:\Users\me\.cargo\bin\cargo.exe clippy", "cargo clippy"),
            ("cargo test --no-run", "cargo test --no-run"),
            ("cargo --locked nextest run", "!cargo --locked nextest run"),
            ("cargo fmt --all --check", "cargo fmt --all --check"),
            ("cargo fmt -- --check", "cargo fmt -- --check"),
            ("cargo xtask test-all", "!>cargo xtask test-all"),
            ("python -m pytest -q tests", "!pytest -q tests"),
            ("python3.12 -X dev -m unittest a", "!python -m unittest a"),
            ("python -m unittest -v", "!python -m unittest -v"),
            ("pytest -v", "!pytest -v"),
            ("tox -v", "!>tox -v"),
            ("ctest -V", "!ctest -V"),
            ("python manage.py test", "!manage.py test"),
            ("uv run --with x pytest a.py", "!pytest a.py"),
            ("uvx ruff check .", "ruff check ."),
            ("poetry run mypy src", "mypy src"),
            ("timeout 60 go test ./...", "!go test ./..."),
            ("env A=1 dotnet test", "!dotnet test"),
            ("npx -y vitest run", "!vitest run"),
            ("npx tsc --noEmit", "tsc --noEmit"),
            (
                "npx playwright test --workers=2",
                "!playwright test --workers=2",
            ),
            ("npm test", "!>npm test"),
            (
                "npm run test:unit -- --run a",
                "!>npm run test:unit -- --run a",
            ),
            ("npm --prefix web run lint", ">npm --prefix web run lint"),
            ("npm exec vitest run", "!vitest run"),
            ("pnpm -r test", "!>pnpm -r test"),
            ("pnpm lint", ">pnpm lint"),
            ("pnpm vite build", "vite build"),
            ("yarn workspace web test", "!>yarn workspace web test"),
            ("yarn typecheck", ">yarn typecheck"),
            ("bun test", "!bun test"),
            ("bun run check-types", ">bun run check-types"),
            ("deno task test", "!>deno task test"),
            ("node --test", "!node --test"),
            (
                "node --import tsx --test a.ts",
                "!node --import tsx --test a.ts",
            ),
            ("make", ">make"),
            ("make -j 8 check", ">make -j 8 check"),
            ("just test", "!>just test"),
            (
                "./gradlew :app:testDebugUnitTest",
                "!>gradlew :app:testDebugUnitTest",
            ),
            ("./gradlew assembleRelease", ">gradlew assembleRelease"),
            ("mvn -q verify", ">mvn -q verify"),
            ("cmake --build out", ">cmake --build out"),
            (
                "cmake --build out --target RUN_TESTS",
                "!>cmake --build out --target RUN_TESTS",
            ),
            ("ctest --test-dir out -V", "!ctest --test-dir out -V"),
            ("bundle exec rspec spec/a.rb", "!rspec spec/a.rb"),
            ("php artisan test", "!artisan test"),
            ("vendor/bin/phpunit", "!phpunit"),
            ("prettier --check .", "prettier --check ."),
            ("black --check .", "black --check ."),
            ("ng test --watch=false", "!ng test --watch=false"),
        ] {
            assert_eq!(about(&line(text)).as_deref(), Some(expected), "{text}");
        }
        let quoted = ["jest", "-t", "a `b`\nc", ""].map(str::to_owned);
        assert_eq!(about(&quoted).unwrap(), "!jest -t \"a 'b' c\" \"\"");
        let long = check(&line(&format!("pytest {}", "a".repeat(500)))).unwrap();
        assert_eq!(long.name.chars().count(), LONGEST_NAME + 1);
    }

    /// Each program with the one that has started it, if that's in the list, and with its exit code.
    #[test]
    fn exit_codes_belong_to_the_program_that_says_the_most() {
        let pytest = ("pytest a", None, Some(5));
        let none: &[&str] = &[];
        for (programs, was_cut, checks, scripts) in [
            (&[pytest][..], false, &["pytest a: 5"][..], none),
            (
                &[
                    ("npm test", None, Some(1)),
                    ("node test.js", Some(0), Some(1)),
                ],
                false,
                &["npm test: 1"],
                &["node test.js: 1"],
            ),
            (
                &[
                    ("python run.py", None, Some(1)),
                    ("pytest a", Some(0), Some(5)),
                ],
                false,
                &["pytest a: 5"],
                none,
            ),
            (
                &[
                    ("python run.py", None, Some(1)),
                    ("pytest a", Some(0), Some(0)),
                ],
                false,
                &["pytest a: 0"],
                &["python run.py: 1"],
            ),
            (
                &[
                    ("npm test", None, Some(0)),
                    ("node run.js", Some(0), Some(0)),
                    ("pytest a", Some(1), Some(5)),
                ],
                false,
                &["pytest a: 5"],
                none,
            ),
            // PowerShell has ended it, or it has failed because nobody has read the rest.
            (
                &[("pytest a", None, Some(-1))],
                true,
                &["pytest a: stopped"],
                none,
            ),
            (&[pytest], true, &["pytest a: ?"], none),
            (
                &[("python x.py", None, Some(120))],
                true,
                none,
                &["python x.py: ?"],
            ),
            (
                &[("python x.py", None, Some(0))],
                true,
                none,
                &["python x.py: 0"],
            ),
            (
                &[("python x.py", None, Some(-1))],
                false,
                none,
                &["python x.py: ?"],
            ),
            (
                &[("python x.py", None, None)],
                false,
                none,
                &["python x.py: ?"],
            ),
        ] {
            let now = SystemTime::now();
            let all = programs.iter().map(|(text, within, code)| Program {
                line: line(text),
                folder: None,
                interest: interest(&line(text)).unwrap(),
                within: *within,
                begun: now,
                ended: code.map(|code| (now, code)),
            });
            let all = Programs {
                all: all.collect(),
                has_gaps: false,
            };
            let seen = seen(&all, &About::new(""), was_cut, Vec::new);
            let show = |name: &str, code: Option<i32>, was_stopped| match code {
                Some(code) => format!("{name}: {code}"),
                None if was_stopped => format!("{name}: stopped"),
                None => format!("{name}: ?"),
            };
            let of_checks = seen.checks.iter();
            let of_checks: Vec<_> = of_checks
                .map(|it| show(&it.name, it.code, it.was_stopped))
                .collect();
            let of_scripts = seen.scripts.iter();
            let of_scripts: Vec<_> = of_scripts
                .map(|it| show(&it.name, it.code, false))
                .collect();
            assert_eq!(of_checks, checks, "{programs:?}");
            assert_eq!(of_scripts, scripts, "{programs:?}");
        }
    }

    /// They work for whoever asks them, also later. So only that one counts.
    #[test]
    fn what_works_for_others_is_no_check() {
        for (text, expected) in [
            (
                "/sdk/MSBuild.exe /nologo /nodemode:8",
                Some(Interest::Neither),
            ),
            (
                "/usr/bin/dotnet /sdk/MSBuild.dll /nologo /nodemode:1 /nodeReuse:true",
                Some(Interest::Neither),
            ),
            ("MSBuild.exe a.sln -m", Some(Interest::Itself)),
            ("dotnet build", Some(Interest::Itself)),
            ("gradlew test", Some(Interest::Both)),
            ("dotnet run", None),
        ] {
            assert_eq!(interest(&line(text)), expected, "{text}");
        }
    }

    /// They only say something about themselves, they change what they find, or they go on for ever.
    #[test]
    fn everything_else_is_none() {
        for text in [
            "cargo",
            "cargo run --bin test",
            "cargo test --help",
            "cargo test -- --list",
            "cargo clippy --fix",
            "cargo fmt",
            "cargo fmt --all",
            "eslint --fix .",
            "ruff check --fix",
            "ruff format",
            "black .",
            "prettier --write .",
            "prettier .",
            "vitest --version",
            "vitest watch",
            "jest --watch",
            "tsc -w",
            "pytest --collect-only",
            "pytest -V",
            "jest -v",
            "gradle -v",
            "ctest -N",
            "make -n test",
            "make install",
            "make clean",
            "npm ci",
            "npm install",
            "npm run dev",
            "npm run lint:fix",
            "npm run test:watch",
            "npm start",
            "yarn",
            "yarn add vitest",
            "node server.js",
            "node test.js",
            "python test_a.py",
            "python -c pytest",
            "git test",
            "rg test",
            "echo cargo test",
            "cmake -B build",
            "go run ./test",
            "dotnet run",
            "bash test.sh",
            "",
        ] {
            assert_eq!(about(&line(text)), None, "{text}");
        }
    }

    /// This is what Windows says about them.
    #[test]
    fn programs_are_recognised_by_what_they_run() {
        const MODULES: &str = r"D:\p\node_modules";
        let node = |rest: &[&str]| {
            let line = [r"C:\Program Files\nodejs\node.exe"].iter().chain(rest);
            line.map(ToString::to_string).collect::<Vec<_>>()
        };
        let script = |path: &str| format!(r"{MODULES}\.bin\\..\{path}");
        for (line, expected) in [
            (node(&[&script(r"vitest\vitest.mjs"), "run"]), "!vitest run"),
            (node(&[&script(r"jest\bin\jest.js")]), "!jest"),
            (node(&[&script(r"eslint\bin\eslint.js"), "."]), "eslint ."),
            (
                node(&[&script(r"typescript\bin\tsc"), "--noEmit"]),
                "tsc --noEmit",
            ),
            (
                node(&[&script(r"@playwright\test\cli.js"), "test"]),
                "!playwright test",
            ),
            (
                node(&[&script(r"prettier\bin\prettier.cjs"), "--check", "."]),
                "prettier --check .",
            ),
            (
                node(&["node_modules/vitest/vitest.mjs", "run"]),
                "!vitest run",
            ),
            (
                node(&["C:/n/node_modules/npm/bin/npm-cli.js", "run", "lint"]),
                ">npm run lint",
            ),
            (
                node(&["C:/n/node_modules/npm/bin/npx-cli.js", "jest"]),
                "!jest",
            ),
            (
                node(&["C:/n/node_modules/yarn/bin/yarn.js", "test"]),
                "!>yarn test",
            ),
            (
                node(&["--test", "only.test.mjs"]),
                "!node --test only.test.mjs",
            ),
            (
                line(r"C:\py\python.exe C:\py\Scripts\pytest.exe a.py"),
                "!pytest a.py",
            ),
            (line(r"C:\py\.venv\Scripts\pytest.exe a.py"), "!pytest a.py"),
            (
                line(r"C:\rb\bin\ruby.exe C:\rb\bin\rake test"),
                "!>rake test",
            ),
            (
                line(r"C:\x\cmd.exe /c D:\p\gradlew.bat test"),
                "!>gradlew test",
            ),
            (
                line(r"C:\x\cmd.exe /d /s /c D:\p\node_modules\.bin\vitest.cmd run"),
                "!vitest run",
            ),
            (
                line(
                    "java.exe -Xmx64m -classpath a.jar org.gradle.wrapper.GradleWrapperMain check",
                ),
                ">gradlew check",
            ),
            (
                line("java org.codehaus.plexus.classworlds.launcher.Launcher -q test"),
                "!>mvn -q test",
            ),
        ] {
            assert_eq!(about(&line).as_deref(), Some(expected), "{line:?}");
        }
        for other in [
            node(&[
                "--require",
                "D:/p/node_modules/vitest/suppress-warnings.cjs",
                "a.js",
            ]),
            node(&[r"D:\p\node_modules\vitest\dist\workers\watchdog.js"]),
            node(&["C:/n/node_modules/npm/bin/npm-prefix.js"]),
            node(&["own.js"]),
            line(r"C:\x\cmd.exe /d /s /c vitest run"),
            line("java -version"),
        ] {
            assert_eq!(about(&other), None, "{other:?}");
        }
    }
}
