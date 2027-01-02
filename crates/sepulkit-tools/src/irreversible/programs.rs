//! What has to be known about programs to find the one that does the work: other names, and
//! programs that only run others.

use std::iter;

use super::{
    Language, base64, code,
    files::{Parameters, folders_of, moves, plain, value, values},
    rules::{is_in_local_cluster, words},
};

pub fn is_option(argument: &str) -> bool {
    argument.len() > 1 && argument.starts_with('-')
}

/// Finds an option, also with a value as in `--option=value`, and among others as in `-xyz`.
/// Returns it as it was given.
pub fn find_option<'a>(arguments: &'a [String], option: &str) -> Option<&'a str> {
    let mut arguments = arguments.iter().peekable();
    while let Some(argument) = arguments.next() {
        let is_it = if let Some((name, value)) = option.split_once('=') {
            // `--skip=publish,sign`
            let has_it = |given: &str| given.split(',').any(|given| given == value);
            argument
                .split_once('=')
                .is_some_and(|(given, values)| given == name && has_it(values))
                || argument == name && arguments.peek().is_some_and(|next| has_it(next))
        } else {
            argument == option
                || argument
                    .split_once('=')
                    .is_some_and(|(name, _)| name == option)
                || option.len() == 2
                    && is_option(option)
                    && is_option(argument)
                    && !argument.starts_with("--")
                    && argument.len() <= 6
                    && argument.contains(&option[1..])
        };
        if is_it {
            return Some(argument);
        }
    }
    None
}

/// How to show a program: without its folder.
pub fn shown(program: &str) -> &str {
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    let end = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find(|end| name.to_ascii_lowercase().ends_with(*end));
    end.map_or(name, |end| &name[..name.len() - end.len()])
}

/// The one name under which a program is known here, in small letters.
pub fn name(program: &str, language: Language) -> String {
    let lower = program.to_lowercase();
    if lower.starts_with('[') || lower.starts_with('.') && !lower.contains(['/', '\\']) {
        // A method, or `.` itself.
        return lower.replacen("[system.", "[", 1);
    }
    let mut name = shown(&lower);
    if let Some((scope, _)) = lower
        .strip_prefix('@')
        .and_then(|name| name.split_once('/'))
        && name.starts_with("cli")
    {
        // `npx @changesets/cli`
        name = scope;
    }
    if let Some((start, _)) = name.split_once('@')
        && !start.is_empty()
    {
        // `npx rimraf@5`
        name = start;
    }
    if name.starts_with("python") && !name.contains(".py") || name == "py" {
        return "python".into();
    }
    if let Some((_, program)) = OTHER_NAMES.iter().find(|(other, _)| *other == name) {
        return (*program).into();
    }
    let gnu = name.strip_prefix('g');
    if let Some(plain) = gnu.filter(|name| GNU.split(' ').any(|it| it == *name)) {
        return plain.into();
    }
    if language == Language::PowerShell
        && let Some((_, full)) = ALIASES
            .iter()
            .find(|(aliases, _)| aliases.split(' ').any(|alias| alias == name))
    {
        return (*full).into();
    }
    name.into()
}

/// Other names of programs. For some, it's that of their package: `npx firebase-tools deploy`.
const OTHER_NAMES: &[(&str, &str)] = &[
    ("firebase-tools", "firebase"),
    ("netlify-cli", "netlify"),
    ("ntl", "netlify"),
    ("vc", "vercel"),
    ("aws-cdk", "cdk"),
    ("eas-cli", "eas"),
    ("aws-amplify", "amplify"),
    ("bfs", "find"),
    ("fdfind", "fd"),
    ("bsdtar", "tar"),
    ("7za", "7z"),
    ("7zr", "7z"),
    ("7zz", "7z"),
];

/// macOS has its own ones, so there these have a `g` in front of their name if they come from Homebrew.
const GNU: &str = "awk cat chgrp chmod chown cp dd find head install ln ls mv rm rmdir sed shred sort \
     tail tar tee timeout truncate unlink xargs";

const ALIASES: &[(&str, &str)] = &[
    ("rm del erase rd rmdir ri", "remove-item"),
    ("cp copy cpi", "copy-item"),
    ("mv move mi", "move-item"),
    ("ren rni", "rename-item"),
    ("cat gc type", "get-content"),
    ("ls dir gci", "get-childitem"),
    ("cd chdir sl", "set-location"),
    ("pushd", "push-location"),
    ("popd", "pop-location"),
    ("pwd gl", "get-location"),
    ("echo write", "write-output"),
    ("% foreach", "foreach-object"),
    ("? where", "where-object"),
    ("select", "select-object"),
    ("sls", "select-string"),
    ("sort", "sort-object"),
    ("tee", "tee-object"),
    ("iex", "invoke-expression"),
    ("icm", "invoke-command"),
    ("saps start", "start-process"),
    ("ii", "invoke-item"),
    ("irm", "invoke-restmethod"),
    ("iwr", "invoke-webrequest"),
    ("ni", "new-item"),
    ("md", "mkdir"),
    ("clc", "clear-content"),
    ("gi", "get-item"),
    ("rvpa", "resolve-path"),
    ("cvpa", "convert-path"),
    ("rp", "remove-itemproperty"),
    ("sv set", "set-variable"),
    ("nv", "new-variable"),
    ("sal", "set-alias"),
    ("nal", "new-alias"),
    ("cli", "clear-item"),
    ("rwmi", "remove-wmiobject"),
    ("rcim", "remove-ciminstance"),
    ("kill spps", "stop-process"),
    ("ps gps", "get-process"),
];

/// Programs that build something. They change the folder that they're in, or one that they're told.
/// Most of their words are names of something else: `npm run build`.
pub fn builds(name: &str) -> bool {
    const BUILDING: &str = "pip pip3 uv poetry npm npx pnpm yarn bun cargo go dotnet docker podman \
         make just gh";
    BUILDING.split_whitespace().any(|it| it == name)
}

/// Whether a program makes something new with the names that it gets.
pub fn creates(name: &str) -> bool {
    const CREATING: &str = "ln mkdir touch mklink new-item cp mv install copy-item move-item tee \
         truncate git rsync scp robocopy xcopy ditto [io.directory]::createdirectory";
    CREATING.split_whitespace().any(|it| it == name)
}

/// Where a program that builds something puts it, if it's told.
pub fn built_in(name: &str, arguments: &[String]) -> Vec<String> {
    const TOLD: &[(&str, &[&str])] = &[
        (
            "pip pip3 uv",
            &["-t", "--target", "--prefix", "--root", "--directory"],
        ),
        (
            "npm npx pnpm yarn bun",
            &["-C", "--prefix", "--dir", "--cwd"],
        ),
        ("cargo", &["--root", "--target-dir"]),
        ("go dotnet docker podman", &["-o", "--output", "-C"]),
        ("make just poetry", &["-C", "--directory"]),
        ("gh", &["-D", "--dir"]),
    ];
    let mut told = TOLD.iter();
    let told = told.find(|(names, _)| names.split(' ').any(|it| it == name));
    let told = told.map_or_else(Vec::new, |(_, options)| values(arguments, options));
    // `docker build -o type=local,dest=x`
    let place = |told: String| match told.split_once("dest=") {
        Some((_, place)) => place.split(',').next().unwrap_or_default().into(),
        None => told,
    };
    told.into_iter().map(place).collect()
}

/// The arguments with which a program can change something.
pub fn changed<'a>(name: &str, arguments: &'a [String]) -> Vec<&'a str> {
    /// What these name is only read.
    const GIVEN: &str = "-r --requirement -c --constraint -f --file --manifest-path --path --project \
         --env-file --config";
    let has = |option| find_option(arguments, option).is_some();
    let all = || arguments.iter().map(String::as_str).collect();
    let words = words(name, arguments);
    let from = |at: usize| words.get(at..).unwrap_or_default().to_vec();
    let only = |word: Option<&&'a str>| word.into_iter().copied().collect();
    match name {
        // They can also take something away from where it was.
        "rsync" if has("--remove-source-files") => all(),
        "zip" if has("-m") || has("--move") => all(),
        "7z" if arguments.iter().any(|it| it == "-sdel") => all(),
        "rsync" | "scp" => from(1),
        "zip" => only(words.first()),
        "7z" if matches!(words.first(), Some(&("a" | "u"))) => only(words.get(1)),
        "7z" => arguments
            .iter()
            .filter_map(|it| it.strip_prefix("-o"))
            .collect(),
        "robocopy" if moves(arguments) => all(),
        "robocopy" | "xcopy" => folders_of(arguments).into_iter().skip(1).collect(),
        "compress-archive" => {
            let parameters = Parameters::new(arguments);
            let to = parameters.get("destination");
            to.or_else(|| parameters.plain.get(1).copied())
                .into_iter()
                .collect()
        }
        "docker" | "podman" if words.contains(&"cp") => only(words.last()),
        "gh" if !words.iter().any(|it| ["clone", "download"].contains(it)) => Vec::new(),
        // With `--undo`, it saves the file itself.
        "sepulkit" if words.first() == Some(&"changes") => Vec::new(),
        _ if builds(name) => {
            let mut arguments = arguments.iter();
            let mut changed = Vec::new();
            while let Some(argument) = arguments.next() {
                let option = argument.split('=').next().unwrap_or_default();
                if !GIVEN.split_whitespace().any(|it| it == option) {
                    changed.push(argument.as_str());
                } else if option == argument {
                    arguments.next();
                }
            }
            changed
        }
        _ => all(),
    }
}

/// Whether a program does nothing to the files that are given to it, or only what `files.rs` knows.
pub fn only_reads(name: &str, arguments: &[String]) -> bool {
    /// `files.rs` knows what these change.
    const KNOWN: &str = "cp copy-item sed perl";
    /// Nobody knows what's in there, but nothing happens to the files themselves.
    const RUNNING: &str = "source . pytest code";
    [KNOWN, RUNNING]
        .iter()
        .any(|names| names.split(' ').any(|it| it == name))
        || name == "tar" && !unpacks(name, arguments)
        || reads(name, arguments)
}

/// Whether nothing at all is different after a program has run.
fn reads(name: &str, arguments: &[String]) -> bool {
    const READING: &str = "cat less more head tail ls stat file wc grep egrep fgrep findstr rg diff cmp \
         comm cd echo printf test [ md5sum sha256sum sha1sum realpath readlink dirname basename \
         tree bat jq yq awk cut tr sort uniq nl column shuf tac strings hexdump xxd od base64 \
         du find fd pushd which type date whoami hostname uname id ps jobs wait \
         get-content get-childitem get-item select-string test-path resolve-path convert-path \
         join-path split-path set-location push-location get-acl get-filehash get-itemproperty \
         import-csv import-clixml write-output write-host format-hex compare-object measure-object \
         get-command get-date get-process";
    /// Of the files in the folder, at least.
    const READING_GIT: &str = "status log diff show ls-files rev-parse branch remote fetch blame grep \
         add commit push tag";
    READING.split_whitespace().any(|reading| reading == name)
        && !(name == "yq" && find_option(arguments, "-i").is_some())
        || name.starts_with("[io.path]::")
        || name.starts_with("[io.file]::read")
        || name.starts_with("[io.file]::exists")
        || name == "git"
            && words(name, arguments).first().is_some_and(|word| {
                READING_GIT
                    .split_whitespace()
                    .any(|reading| reading == *word)
            })
}

/// Whether a program adds something to files.
pub fn adds(name: &str) -> bool {
    ["tee", "tee-object", "add-content", "out-file"].contains(&name)
}

/// Whether a program doesn't look into the files that it gets, but only says something about them.
pub fn only_names(name: &str) -> bool {
    const KNOWN: &str = "ls dir stat test [ echo printf cd pushd find git basename dirname realpath readlink \
                         get-childitem get-item test-path resolve-path split-path join-path write-output \
                         write-host set-location push-location";
    KNOWN.split(' ').any(|it| it == name)
}

/// Whether the arguments of a program can be variables that get another value.
pub fn changes_variables(name: &str) -> bool {
    [
        "unset",
        "env",
        "export",
        "set-item",
        "clear-item",
        "remove-item",
        "[environment]::setenvironmentvariable",
        "setx",
    ]
    .contains(&name)
}

/// Whether there's certainly nothing new after a program has run.
pub fn makes_nothing(name: &str, arguments: &[String]) -> bool {
    const DELETING: [&str; 4] = ["rm", "rmdir", "unlink", "remove-item"];
    DELETING.contains(&name) || changes_nothing(name, arguments)
}

/// Whether all files are certainly the same after a program has run.
pub fn changes_nothing(name: &str, arguments: &[String]) -> bool {
    const NOTHING: &str = "sleep start-sleep kill stop-process clear \
         cls clear-host true false exit out-null foreach-object where-object select-object \
         sort-object pwd get-location set-strictmode command hash where where.exe df free uptime \
         locale nproc stty chcp pkill killall taskkill tasklist ping get-module get-variable break \
         continue return : wait ulimit umask";
    /// These only show something if this is the next word.
    const SHOWING: &[(&str, &str)] = &[
        (
            "docker podman nerdctl",
            "ps images logs inspect version info stats top port",
        ),
        ("kubectl oc", "get describe logs version explain top"),
        ("npm pnpm yarn", "ls list view outdated why"),
    ];
    let shows = || {
        let mut showing = SHOWING.iter();
        let known = showing.find(|(names, _)| names.split(' ').any(|it| it == name));
        let verb = words(name, arguments).first().copied();
        known
            .zip(verb)
            .is_some_and(|((_, verbs), verb)| verbs.split(' ').any(|it| it == verb))
    };
    let is_about_version =
        || matches!(arguments, [it] if ["-v", "-V", "--version"].contains(&&**it));
    reads(name, arguments)
        || NOTHING.split_whitespace().any(|it| it == name)
        || is_about_version()
        || shows()
}

/// Whether a program puts files into the current folder without saying which ones.
pub fn unpacks(name: &str, arguments: &[String]) -> bool {
    let has = |option| find_option(arguments, option).is_some();
    match name {
        "tar" => {
            // `xzf` is as good as `-xzf`.
            let first = arguments.first().filter(|first| !is_option(first));
            first.is_some_and(|first| first.contains('x'))
                || has("-x")
                || has("--extract")
                || has("--get")
        }
        "curl" => has("-O") || has("--remote-name") || has("--remote-name-all"),
        "wget" => !has("-O") && !has("--output-document") && !has("--spider"),
        "gh" => {
            let words = words(name, arguments);
            words.iter().any(|it| ["clone", "download"].contains(it))
        }
        "docker" | "podman" => {
            let words = words(name, arguments);
            words.contains(&"cp") && words.last().is_some_and(|to| !to.contains(':'))
        }
        "7z" => !arguments
            .first()
            .is_some_and(|it| ["l", "t"].contains(&&**it)),
        "patch" => {
            let given = plain(arguments, "-p -i -d -o -r -B -F -V -Y -z");
            given.is_empty() && !has("--dry-run")
        }
        "unzip" | "expand-archive" | "git" => true,
        _ => false,
    }
}

/// Programs that run another one: their names, the word that has to follow, if any, the options that
/// take a value, and how many arguments of its own come before the other program.
const WRAPPERS: &[(&str, &str, &str, usize)] = &[
    (
        "sudo doas gsudo pkexec",
        "",
        "-u -g -p -C -D -h -r -t -T -U --user --group --chdir",
        0,
    ),
    (
        "env cross-env cross-env-shell",
        "",
        "-u -C --unset --chdir",
        0,
    ),
    (
        "command builtin exec nohup setsid winpty busybox toybox caffeinate corepack",
        "",
        "-a",
        0,
    ),
    (
        "time nice ionice",
        "",
        "-n -c -f -o --adjustment --class --format --output",
        0,
    ),
    ("timeout", "", "-s -k --signal --kill-after", 1),
    (
        "flock",
        "",
        "-w -E --wait --timeout --conflict-exit-code",
        1,
    ),
    ("script", "", "-E -F -I -O -B -T -m -o -t", 1),
    ("runuser", "", "-u -g -G --user --group --supp-group", 0),
    (
        "tmux",
        "new-session|new",
        "-s -n -c -t -x -y -F -e -f -L -S",
        0,
    ),
    (
        "tmux",
        "new-window|neww|split-window|splitw|respawn-pane",
        "-n -c -t -F -e -l -p -L -S",
        0,
    ),
    ("tmux", "run-shell|run", "-c -t -d -L -S", 0),
    ("tmux", "send-keys|send", "-t -N -L -S", 0),
    ("screen", "", "-S -t -c -h -s -T -e -p -dmS -DmS", 0),
    ("sshpass", "", "-p -f -d -P", 0),
    ("stdbuf", "", "-i -o -e --input --output --error", 0),
    ("strace", "", "-a -b -e -E -I -o -O -p -P -s -S -u -X", 0),
    ("ltrace", "", "-a -A -D -e -F -l -n -o -p -s -u -w -x -X", 0),
    ("watch", "", "-n -q -s --interval --equexit --shotsdir", 0),
    (
        "xargs",
        "",
        "-I -n -P -L -d -a -E -s --max-args --max-procs --delimiter --arg-file",
        0,
    ),
    (
        "parallel",
        "",
        "-a -C -d -E -I -j -J -l -L -n -N -P -s -S --arg-file --arg-file-sep --arg-sep --basefile --bf \
         --block --block-size --colsep --compress-program --delay --delimiter --env --eof --halt \
         --halt-on-error --header --id --jobs --joblog --limit --load --max-args --max-chars \
         --max-lines --max-procs --max-replace-args --memfree --memsuspend --nice --profile --recend \
         --recstart --res --results --retries --return --rpl --semaphorename --semaphoretimeout \
         --seqreplace --slf --sshdelay --sshlogin --sshloginfile --st --tagstring --tempdir --template \
         --termseq --tf --timeout --tmpdir --transferfile --trc --trim --wd --workdir",
        0,
    ),
    (
        "npx bunx pnpx uvx",
        "",
        "-p --package --from --with --python",
        0,
    ),
    (
        "npm",
        "exec|x",
        "-p --package -C --prefix -w --workspace",
        0,
    ),
    ("pnpm yarn bun", "exec|dlx|x", PACKAGE_MANAGER_VALUES, 0),
    (
        "uv poetry pdm hatch pipenv rye pixi pipx",
        "run",
        "--with --python -p --package --from --spec --group --only-group --extra --directory \
         --project --env-file -e",
        0,
    ),
    ("deno", "run", "", 0),
    ("go", "run", "-C -exec -tags -ldflags -gcflags -mod", 0),
    (
        "doppler op infisical",
        "run",
        "-p -c --env --project --config --env-file",
        0,
    ),
    ("aws-vault", "exec", "-d --duration --region", 1),
    ("bundle", "exec", "", 0),
    ("conda mamba micromamba", "run", "-n -p --name --prefix", 0),
    ("mise", "exec|x", "", UP_TO_DASHES),
    ("asdf", "exec", "", 0),
    ("volta fnm", "exec|run", "--using --node --npm", 0),
    (
        "systemd-run",
        "",
        "-u -p -E --unit --property --slice --setenv",
        0,
    ),
    ("dotenv", "", "-e -f -c -v", 0),
    ("direnv", "exec", "", 1),
    (
        "wsl",
        "",
        "-d -u --distribution --user --cd --shell-type",
        0,
    ),
    ("ssh", "", SSH_VALUES, 0),
    (
        "plink",
        "",
        "-P -l -pw -pwfile -i -m -D -L -R -hostkey -load",
        0,
    ),
    ("tailscale", "ssh", "", 1),
    (
        "heroku",
        "run|run:detached",
        "-a --app -r --remote -s --size -e --env --type",
        0,
    ),
];
const SSH_VALUES: &str = "-B -b -c -D -E -e -F -I -i -J -L -l -m -O -o -p -Q -R -S -W -w";
const PACKAGE_MANAGER_VALUES: &str = "-p --package -C --dir --cwd --filter -F";
/// Everything in front of `--` is its own.
const UP_TO_DASHES: usize = usize::MAX;

/// Programs that run a script, and their options that take a value.
const INTERPRETERS: &[(&str, &str)] = &[
    ("python", "-W -X"),
    (
        "node tsx ts-node",
        "-r --require --import --loader --experimental-loader --env-file -P --project",
    ),
    ("ruby", "-I -r -C -E"),
    ("perl", "-I"),
    ("php", "-d"),
];

pub fn is_interpreter(name: &str) -> bool {
    let mut all = INTERPRETERS.iter().flat_map(|(names, _)| names.split(' '));
    all.any(|it| it == name)
}

/// What these package managers can do themselves. They take everything else for a program or a
/// script of the project.
const PACKAGE_MANAGERS: &[(&str, &str)] = &[
    (
        "pnpm",
        "add install i install-test it update up upgrade remove rm uninstall un unlink link ln \
         import rebuild rb prune fetch dedupe audit list ls ll la outdated why licenses test t \
         start run run-script exec dlx create publish pack server store root bin setup init \
         deploy doctor config c env patch patch-commit patch-remove cache self-update help \
         completion login logout whoami view info approve-builds recursive multi m",
    ),
    (
        "yarn",
        "add install init remove upgrade upgrade-interactive up run exec dlx node npm pack plugin \
         policies publish rebuild self-update set stage unlink unplug version versions why \
         workspace workspaces link info import global generate-lock-entry create config check \
         cache bin autoclean audit constraints dedupe explain search patch patch-commit login \
         logout list licenses owner tag team test start help outdated",
    ),
    (
        "bun",
        "run install i add a remove rm update outdated link unlink patch pm build init create \
         upgrade repl test x publish audit info why exec c completions",
    ),
];

/// Whether a program puts the words together again and gives them to a shell.
pub fn takes_script(name: &str) -> bool {
    ["tmux", "watch", "cross-env-shell"].contains(&name)
}

/// The folder in which a program starts another one, if its own arguments say so.
pub fn folder_for(name: &str, own: &[String]) -> Option<String> {
    let options: &[&str] = match name {
        "env" | "pnpm" => &["-C", "--chdir", "--dir"],
        "sudo" => &["-D", "--chdir"],
        "yarn" | "bun" => &["--cwd"],
        "uv" => &["--directory"],
        "tmux" => &["-c"],
        _ => return None,
    };
    value(own, options)
}

/// If a program only runs another one, returns that with its arguments.
pub fn inner(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    let after = |options: &[&str]| {
        let at = arguments.iter().position(|it| options.contains(&&**it))?;
        Some(&arguments[at + 1..])
    };
    match name {
        // `env -S 'a b' c`
        "env" if let Some([text, rest @ ..]) = after(&["-S", "--split-string"]) => {
            let own = &arguments[..arguments.len() - rest.len() - 2];
            return inner(name, &[own, &split(text), rest].concat());
        }
        "nix" => return after(&["-c", "--command"]).map(Into::into),
        "git" => {
            let shell = |script: String| Some(vec!["sh".into(), "-c".into(), script]);
            return match *words(name, arguments) {
                ["submodule", "foreach", ..] => shell(after(&["foreach"])?.join(" ")),
                ["rebase", ..] => shell(value(arguments, &["-x", "--exec"])?),
                ["bisect", "run", ..] => after(&["run"]).map(Into::into),
                _ => None,
            };
        }
        _ => {}
    }
    if let Some(script) = script(name, arguments) {
        return Some(script);
    }
    if let Some(line) = from_project(name, arguments) {
        return Some(without_dot(line));
    }
    let first = arguments.first().map(String::as_str).unwrap_or_default();
    let is_about_itself = match name {
        // `command -v git` only says where it is.
        "command" => first.starts_with("-v") || first.starts_with("-V"),
        "wsl" => {
            first.starts_with("--")
                && ![
                    "--",
                    "--exec",
                    "--distribution",
                    "--user",
                    "--cd",
                    "--system",
                ]
                .contains(&first)
                || ["-l", "-t", "-s"].contains(&first)
        }
        _ => false,
    };
    if is_about_itself {
        return None;
    }
    let is_it = |names: &str| names.split(' ').any(|wrapper| wrapper == name);
    let mut known = WRAPPERS.iter().filter(|(names, ..)| is_it(names));
    // `env A=B program`. For all others, it's part of what they run.
    let takes_variables = "env cross-env cross-env-shell sudo doas time"
        .split(' ')
        .any(|it| it == name);
    let line = known.find_map(|(_, word, values, own)| {
        behind(arguments, word, values, *own, takes_variables)
    })?;
    Some(match name {
        "command" | "builtin" | "time" => line.into(),
        "deno" => as_file(line),
        "uv" if line.first().is_some_and(|it| it.ends_with(".py")) => as_file(line),
        _ => without_dot(line.into()),
    })
}

/// What a program from [`WRAPPERS`] runs, or `None` if its word isn't there.
fn behind<'a>(
    arguments: &'a [String],
    word: &str,
    values: &str,
    mut own: usize,
    takes_variables: bool,
) -> Option<&'a [String]> {
    let mut rest = arguments;
    let mut word = Some(word).filter(|word| !word.is_empty());
    while let [first, others @ ..] = rest {
        if word.is_some_and(|word| word.split('|').any(|word| word == first)) {
            word = None;
        } else if takes_next(values, first).is_some() {
            rest = others.get(1..).unwrap_or_default();
            continue;
        } else if first == "--" && own == UP_TO_DASHES {
            own = 0;
        } else if is_option(first) || takes_variables && first.contains('=') {
            // It's for the program that starts the other one.
        } else if word.is_some() {
            return None;
        } else if own > 0 {
            own = own.saturating_sub(usize::from(own != UP_TO_DASHES));
        } else {
            break;
        }
        rest = others;
    }
    word.is_none().then_some(rest)
}

/// Whether only a shell itself can do that. Other programs don't find it, or it changes nothing for the
/// shell that has started them.
pub fn is_part_of_shells(name: &str) -> bool {
    const PARTS: &str = "cd pushd popd export set unset read source shift";
    PARTS.split(' ').any(|it| it == name)
}

/// `go run .` runs the program in the current folder. In a shell, that name would mean `source`.
fn without_dot(mut line: Vec<String>) -> Vec<String> {
    if let Some(program) = line.first_mut().filter(|it| *it == ".") {
        *program = "./program".into();
    }
    line
}

/// What a container gets from this computer.
#[derive(Default)]
pub struct Container {
    /// Where its program starts.
    pub folder: Option<String>,
    /// Folders that it may change, and where they are in there.
    pub mounts: Vec<(String, String)>,
}

/// If a program runs another one on another computer or in a container, returns that with its
/// arguments. A shell without arguments gets its commands through the pipe.
/// `cluster` is the one of `kubectl`.
pub fn elsewhere(
    name: &str,
    arguments: &[String],
    cluster: &dyn Fn() -> Option<String>,
) -> Option<(Vec<String>, Option<Container>)> {
    let shell = |script: Option<String>| {
        let shell = ["sh", "-c"].iter().map(ToString::to_string);
        match script {
            Some(script) => shell.chain([script]).collect(),
            None => shell.take(1).collect(),
        }
    };
    let script = |line: Vec<String>| shell((!line.is_empty()).then(|| line.join(" ")));
    let after_dashes = || {
        let start = arguments.iter().position(|argument| argument == "--");
        start.map(|start| arguments[start + 1..].to_vec())
    };
    let words = words(name, arguments);
    let has_both = |one, other| words.windows(2).any(|pair| *pair == [one, other]);
    let line = match (name, &*words) {
        ("ssh" | "plink", _) => {
            // The first one is the computer. More options may follow.
            let line = inner(name, arguments).unwrap_or_default();
            script(inner(name, line.get(1..)?).unwrap_or_default())
        }
        ("tailscale", ["ssh", ..]) | ("heroku", ["run" | "run:detached", ..]) => {
            script(inner(name, arguments)?)
        }
        ("gcloud", _) if has_both("compute", "ssh") => {
            let given = value(arguments, &["--command"]);
            shell(given.or_else(|| after_dashes().map(|line| line.join(" "))))
        }
        ("fly" | "flyctl", ["ssh", "console", ..]) => shell(value(arguments, &["-C", "--command"])),
        ("ansible", _) => {
            let module = value(arguments, &["-m", "--module-name"]);
            let runs = ["shell", "command", "raw"];
            if module.is_some_and(|module| !runs.iter().any(|it| module.ends_with(it))) {
                return None;
            }
            shell(Some(value(arguments, &["-a", "--args"])?))
        }
        ("kubectl" | "oc", ["exec", ..]) => {
            // One on this computer is like any other container.
            let is_here = is_in_local_cluster(name, arguments, cluster);
            return Some((after_dashes()?, is_here.then(Container::default)));
        }
        ("docker" | "podman" | "nerdctl", ["compose" | "container", verb, ..] | [verb, ..])
        | ("docker-compose" | "podman-compose", [verb, ..])
            if ["exec", "run"].contains(verb) =>
        {
            let start = arguments.iter().position(|argument| argument == verb)?;
            return contained(&arguments[start + 1..]);
        }
        _ => return None,
    };
    Some((line, None))
}

/// The options of `docker run`, `docker exec` and `docker compose run` that take a value.
const CONTAINER_VALUES: &str = "-v --volume --mount -w --workdir --entrypoint -e --env --env-file \
     --name -p --publish --network --net --network-alias -u --user --group-add -m --memory \
     --memory-swap --cpus --cpu-shares --cpuset-cpus --platform --gpus -h --hostname --add-host \
     --label -l --label-file --restart --pull --shm-size --ipc --pid --uts --userns --cgroupns \
     --device --cap-add --cap-drop --security-opt --tmpfs --ulimit --log-driver --log-opt --link \
     --dns --ip --ip6 --mac-address --expose --volumes-from --volume-driver --runtime --isolation \
     --stop-signal --stop-timeout --health-cmd --health-interval --health-retries \
     --health-timeout --health-start-period --cidfile --sysctl --annotation --detach-keys --index \
     -a --attach";

/// The program that runs in a container, from the options on.
fn contained(arguments: &[String]) -> Option<(Vec<String>, Option<Container>)> {
    let mut container = Container::default();
    let mut line = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if !is_option(argument) {
            // This one is the image or the container.
            line.extend(arguments.cloned());
            break;
        }
        let (option, value) = match argument.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => match takes_next(CONTAINER_VALUES, argument) {
                Some(option) => (option, arguments.next().map(String::as_str)),
                None => (argument.as_str(), None),
            },
        };
        match (option, value) {
            ("-w" | "--workdir", value) => container.folder = value.map(Into::into),
            ("-v" | "--volume", Some(value)) => container.mounts.extend(volume(value)),
            ("--mount", Some(value)) => container.mounts.extend(mount(value)),
            ("--entrypoint", Some(program)) => line.push(program.to_owned()),
            _ => {}
        }
    }
    // Without a program, it's the one of the image. That gets the folders, too.
    let is_something = !line.is_empty() || !container.mounts.is_empty();
    is_something.then_some((line, Some(container)))
}

/// `~/x:/x:rw`, but not `name:/x`, which isn't a folder of this computer.
fn volume(text: &str) -> Option<(String, String)> {
    // `C:/x:/x`
    let has_drive = text.starts_with(char::is_alphabetic) && text.get(1..2) == Some(":");
    let drive = if has_drive { 2 } else { 0 };
    let at = drive + text.get(drive..)?.find(":/")?;
    let (from, to) = (&text[..at], &text[at + 1..]);
    let (to, options) = to.split_once(':').unwrap_or((to, ""));
    let is_folder = from.starts_with(['.', '~']) || from.contains(['/', '\\']);
    let is_open = !options.split(',').any(|option| option == "ro");
    (is_folder && is_open).then(|| (from.into(), to.into()))
}

/// `type=bind,source=~/x,target=/x`
fn mount(text: &str) -> Option<(String, String)> {
    let value = |names: &[&str]| {
        let mut parts = text.split(',').filter_map(|part| part.split_once('='));
        parts.find_map(|(name, value)| names.contains(&name).then(|| value.to_owned()))
    };
    let is_open = !text
        .split(',')
        .any(|part| part.starts_with("readonly") || part == "ro");
    if value(&["type"]).as_deref() != Some("bind") || !is_open {
        return None;
    }
    value(&["source", "src"]).zip(value(&["target", "destination", "dst"]))
}

/// Which of these options takes the next argument. Of several letters, that can only be the last
/// one: `-itv a:b`
pub fn takes_next<'a>(options: &'a str, argument: &str) -> Option<&'a str> {
    let find = |argument: &str| options.split_whitespace().find(|it| *it == argument);
    let letters = argument.strip_prefix('-').unwrap_or_default();
    let is_group = letters.chars().all(|letter| letter.is_ascii_alphanumeric());
    find(argument).or_else(|| {
        let mut each = letters.chars().filter(|_| is_group);
        let first = each.find_map(|letter| find(&format!("-{letter}")));
        first.filter(|_| each.next().is_none())
    })
}

/// What a shell or an interpreter gets as its script is a file, also without a folder in front of it.
pub fn as_file(line: &[String]) -> Vec<String> {
    let mut line = without_dot(line.to_vec());
    if let Some(file) = line.first_mut()
        && !file.contains(['/', '\\'])
    {
        file.insert_str(0, "./");
    }
    line
}

/// Whether an interpreter gets a file, and nothing through the pipe.
pub fn has_file(name: &str, arguments: &[String]) -> bool {
    let is_it = |names: &str| names.split(' ').any(|it| it == name);
    let known = INTERPRETERS.iter().find(|(names, _)| is_it(names));
    let values = known.map_or("", |(_, values)| *values);
    let given = plain(arguments, values);
    given.first().is_some_and(|file| file != "-") && arguments.iter().all(|it| it != "-")
}

/// The script that an interpreter runs, or `python -m module`, with its arguments.
fn script(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    let (_, values) = INTERPRETERS
        .iter()
        .find(|(names, _)| names.split(' ').any(|interpreter| interpreter == name))?;
    let mut rest = arguments;
    while let [first, others @ ..] = rest {
        if name == "python"
            && let Some(module) = code::module(first)
        {
            let module = Some(module.to_owned()).filter(|module| !module.is_empty());
            return Some(module.into_iter().chain(others.iter().cloned()).collect());
        }
        match first.as_str() {
            // The code is among the arguments, or it comes through the pipe. The last two only look
            // for mistakes in it.
            "-" | "-c" | "-e" | "-p" | "--eval" | "--print" | "--check" | "-l" => return None,
            option if takes_next(values, option).is_some() => {
                rest = others.get(1..).unwrap_or_default();
            }
            option if code::behind(name, option).is_some() => return None,
            option if is_option(option) => rest = others,
            _ => return Some(as_file(rest)),
        }
    }
    None
}

/// `yarn vite build` runs a program that the project has installed, or one of its own scripts.
fn from_project(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    let (_, own) = PACKAGE_MANAGERS
        .iter()
        .find(|(manager, _)| *manager == name)?;
    let after_options = |arguments: &[String]| {
        let mut rest = arguments;
        while let [first, others @ ..] = rest
            && is_option(first)
        {
            let has_value = takes_next(PACKAGE_MANAGER_VALUES, first).is_some();
            rest = others.get(usize::from(has_value)..).unwrap_or_default();
        }
        rest.to_vec()
    };
    let rest = after_options(arguments);
    match rest.first()?.as_str() {
        "run" if name != "pnpm" => Some(after_options(&rest[1..])),
        "workspace" if name == "yarn" => {
            let after_name = rest.get(2..).unwrap_or_default();
            Some([&["yarn".to_owned()], after_name].concat())
        }
        word if own.split_whitespace().any(|own| own == word) => None,
        _ => Some(rest),
    }
}

/// Whoever develops Sepulkit also starts it with `cargo run -p sepulkit-cli -- trust`. What other programs
/// of a project do, only they know.
pub fn sepulkit_from_cargo(arguments: &[String], folder: &str) -> Option<Vec<String>> {
    const VALUES: &str = "-p --package --bin --example -F --features -j --jobs --profile --target \
         --target-dir --manifest-path --message-format --color --config -Z -C";
    let last = |path: &str, at: usize| -> Option<String> {
        let mut parts = path.rsplit(['/', '\\']).filter(|part| !part.is_empty());
        parts.nth(at).map(Into::into)
    };
    let mut names = Vec::new();
    let mut is_run = false;
    let mut rest = arguments;
    while let [first, others @ ..] = rest {
        rest = others;
        if first == "--" {
            break;
        } else if first.starts_with('+') {
            continue;
        } else if !is_option(first) {
            if is_run {
                rest = &arguments[arguments.len() - others.len() - 1..];
                break;
            }
            is_run = ["run", "r"].contains(&first.as_str());
            if !is_run {
                return None;
            }
            continue;
        }
        let (option, value) = match first.split_once('=') {
            Some((option, value)) => (option, value),
            None if VALUES.split_whitespace().any(|it| it == first) => {
                let (value, others) = others.split_first()?;
                rest = others;
                (first.as_str(), value.as_str())
            }
            None => continue,
        };
        match option {
            "-p" | "--package" | "--bin" => names.push(value.to_owned()),
            "-C" => names.extend(last(value, 0)),
            "--manifest-path" => names.extend(last(value, 1)),
            _ => {}
        }
    }
    if names.is_empty() {
        names.extend(last(folder, 0));
    }
    let is_sepulkit = |name: &String| ["sepulkit", "sepulkit-cli"].contains(&name.as_str());
    (is_run && names.iter().any(is_sepulkit)).then(|| [&["sepulkit".to_owned()], rest].concat())
}

/// In the old PowerShell, `curl` and `wget` are only other names of `Invoke-WebRequest`.
pub fn is_web_request(arguments: &[String]) -> bool {
    const OWN: [&str; 3] = ["-outfile", "-uri", "-usebasicparsing"];
    arguments
        .iter()
        .any(|it| OWN.contains(&&*it.to_lowercase()))
}

/// The folders in `PATH`. On Windows, a script for bash can have both signs in it: `C:/a:C:/b;C:/c`
pub fn folders_in(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = path;
    iter::from_fn(move || {
        let has_drive = |rest: &str| {
            let after = rest.strip_prefix(|it: char| it.is_ascii_alphabetic());
            after.is_some_and(|after| after.starts_with(":/") || after.starts_with(":\\"))
        };
        let start = if has_drive(rest) { 2 } else { 0 };
        let end = rest[start..].find([':', ';']).map(|at| start + at);
        let folder = &rest[..end.unwrap_or(rest.len())];
        let is_over = rest.is_empty();
        rest = end.map_or("", |end| &rest[end + 1..]);
        (!is_over).then_some(folder)
    })
}

/// A command of `parallel` with `{}` at each place that gets an item.
pub fn with_items(command: &str) -> String {
    let parts = ["{.}", "{/}", "{//}", "{/.}"].map(Into::into);
    let numbers = (1..10).map(|number| format!("{{{number}}}"));
    let mut command = command.to_owned();
    for place in parts.into_iter().chain(numbers) {
        command = command.replace(&place, "{}");
    }
    if !command.contains("{}") {
        command.push_str(" {}");
    }
    command
}

/// Puts arguments together to a line for a shell. Those with spaces get quotes.
pub fn joined(line: &[String], quote: char) -> String {
    let quoted = line.iter().map(|argument| {
        if argument.contains(char::is_whitespace) {
            // Nothing helps against a quote in `cmd`.
            let escaped = argument.replace('\'', if quote == '\'' { r"'\''" } else { "'" });
            format!("{quote}{escaped}{quote}")
        } else {
            argument.clone()
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// Where the script for a shell is.
#[derive(Debug, PartialEq)]
pub enum Script<'a> {
    /// Among the arguments. The rest of them is for the script.
    Text(String, &'a [String]),
    /// It comes through the pipe.
    Input(&'a [String]),
    /// In a file, which comes first here. Nobody looks into it.
    File(&'a [String]),
}

pub fn bash_script(arguments: &[String]) -> Script<'_> {
    let mut rest = arguments;
    let mut is_text = false;
    let mut is_input = false;
    while let [first, others @ ..] = rest {
        if !first.starts_with(['-', '+']) {
            break;
        }
        rest = others;
        if first == "--" {
            // `sh -s -- -c x`
            break;
        } else if first.starts_with("--") {
            continue;
        }
        if first == "-n" {
            // It only looks for mistakes.
            return Script::File(&[]);
        }
        is_text |= first.contains('c');
        is_input |= first == "-s";
        // `-euo pipefail`
        if first.ends_with(['o', 'O']) {
            rest = others.get(1..).unwrap_or_default();
        }
    }
    match rest {
        [text, given @ ..] if is_text => Script::Text(text.clone(), given),
        [file, given @ ..] if file == "/dev/stdin" => Script::Input(given),
        given if is_input || given.is_empty() => Script::Input(given),
        line => Script::File(line),
    }
}

pub fn powershell_script<'a>(name: &str, arguments: &'a [String]) -> Script<'a> {
    let mut rest = arguments;
    while let [first, others @ ..] = rest {
        let lower = first.to_lowercase();
        let Some(option) = lower.strip_prefix(['-', '/']) else {
            break;
        };
        rest = others;
        // Names may be cut short.
        let is = |full: &str| !option.is_empty() && full.starts_with(option);
        if option.is_empty() {
            return Script::Input(rest);
        } else if is("command") {
            break;
        } else if is("encodedcommand") || option == "ec" {
            let code = others
                .first()
                .map(|code| base64::decoded(code).unwrap_or(code.clone()));
            return Script::Text(code.unwrap_or_default(), &[]);
        } else if is("file") {
            return Script::File(rest);
        } else if [
            "executionpolicy",
            "windowstyle",
            "workingdirectory",
            "version",
            "outputformat",
        ]
        .iter()
        .any(|full| is(full))
            || [
                "ep",
                "wd",
                "inputformat",
                "configurationname",
                "settingsfile",
            ]
            .contains(&option)
        {
            rest = others.get(1..).unwrap_or_default();
        }
    }
    match rest {
        [] => Script::Input(rest),
        [only] if only == "-" => Script::Input(&[]),
        // Without an option, PowerShell 7 takes it for a file and the old one for a command.
        [first, ..] if name == "pwsh" && first.to_lowercase().ends_with(".ps1") => {
            Script::File(rest)
        }
        _ => Script::Text(rest.join(" "), &[]),
    }
}

/// Takes the arguments of `Start-Process` apart. Returns a program with its arguments, and the
/// folder that it starts in.
pub fn started(arguments: &[String]) -> (Vec<String>, Option<&str>) {
    let mut program = None;
    let mut given = Vec::new();
    let mut folder = None;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        // `-FilePath:git`, as from a table.
        let named = argument.split_once(':').filter(|(name, _)| {
            let name = name.to_lowercase();
            ["-filepath", "-argumentlist", "-workingdirectory"].contains(&&*name)
        });
        if let Some((name, value)) = named {
            match name.to_lowercase().as_str() {
                "-filepath" => program = Some(value.to_owned()),
                "-argumentlist" => given.push(value),
                _ => folder = Some(value),
            }
            continue;
        }
        match &*argument.to_lowercase() {
            "-filepath" | "-path" => program = arguments.next().cloned(),
            "-workingdirectory" | "-wo" => folder = arguments.next().map(String::as_str),
            "-verb"
            | "-windowstyle"
            | "-credential"
            | "-environment"
            | "-erroraction"
            | "-ea"
            | "-redirectstandardoutput"
            | "-redirectstandarderror"
            | "-redirectstandardinput" => {
                arguments.next();
            }
            "-argumentlist" | "-args" | "-arg" | "-a" | "-wait" | "-nonewwindow" | "-passthru"
            | "-loaduserprofile" | "-usenewenvironment" => {}
            // In `cmd` it's `start "title" /wait program`.
            "" | "/b" | "/wait" | "/min" | "/max" if program.is_none() => {}
            // Everything else is for the program.
            _ if program.is_none() => program = Some(argument.clone()),
            _ => given.push(argument.as_str()),
        }
    }
    let mut line = vec![program.unwrap_or_default()];
    line.extend(split(&given.join(" ")));
    (line, folder)
}

/// Splits a command line at spaces that aren't in quotes, like most programs on Windows do.
pub fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = None;
    let mut in_quotes = false;
    for char in line.chars() {
        if char == '"' {
            in_quotes = !in_quotes;
            word.get_or_insert_with(String::new);
        } else if char.is_whitespace() && !in_quotes {
            words.extend(word.take());
        } else {
            word.get_or_insert_with(String::new).push(char);
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_have_one_name() {
        for (program, expected) in [
            (r"C:\Program Files\Git\bin\git.EXE", "git"),
            ("/usr/bin/rm", "rm"),
            ("rimraf@5.0.1", "rimraf"),
            ("@changesets/cli@latest", "changesets"),
            ("@vscode/vsce", "vsce"),
            ("python3.12", "python"),
            ("python_version.py", "python_version.py"),
            ("firebase-tools@13", "firebase"),
            ("@aws-amplify/cli", "amplify"),
            ("[System.IO.File]::Delete", "[io.file]::delete"),
            (".", "."),
            ("./deploy.sh", "deploy.sh"),
        ] {
            assert_eq!(name(program, Language::Bash), expected);
        }
        assert_eq!(name("rm", Language::Bash), "rm");
        assert_eq!(name("RM", Language::PowerShell), "remove-item");
    }

    #[test]
    fn wrappers_come_off() {
        for (line, expected) in [
            ("sudo -u root rm x", Some("rm x")),
            ("sudo -Hu root rm x", Some("rm x")),
            ("sudo -Hnuroot rm x", Some("rm x")),
            ("xargs -0tI % rm %", Some("rm %")),
            ("env -i A=1 B= rm x", Some("rm x")),
            ("timeout -k 5 10m rm -f x", Some("rm -f x")),
            ("npx --yes rimraf x", Some("rimraf x")),
            ("pnpm --filter a exec rimraf x", Some("rimraf x")),
            ("pnpm install", None),
            ("uv run --with x twine upload", Some("twine upload")),
            ("python -m twine upload", Some("twine upload")),
            ("python -umtwine upload", Some("twine upload")),
            ("python -mtwine upload", Some("twine upload")),
            ("python .", Some("./program")),
            ("perl -I a x b", Some("./x b")),
            ("perl -ne'a' x", None),
            ("python -u x.py -m a", Some("./x.py -m a")),
            ("python -c x", None),
            ("python -uc x", None),
            ("python -uW a x.py b", Some("./x.py b")),
            ("node -pe x", None),
            ("ruby -wE a x.rb b", Some("./x.rb b")),
            ("php -nr x", None),
            ("python - x", None),
            ("node --check x.js", None),
            ("sshpass -p x ssh a", Some("ssh a")),
            ("node --import tsx a/x.mts b", Some("a/x.mts b")),
            ("node -e x", None),
            ("php artisan x", Some("./artisan x")),
            ("deno run -A x.ts", Some("./x.ts")),
            ("yarn --cwd a vite build", Some("vite build")),
            ("yarn run -T vite build", Some("vite build")),
            ("yarn workspace a vite build", Some("yarn vite build")),
            ("yarn add vite", None),
            ("pnpm run vite", None),
            ("pnpm -F a vite", Some("vite")),
            ("pnpm -rF a exec rimraf x", Some("rimraf x")),
            ("bun x.ts", Some("x.ts")),
            ("aws-vault exec prod -- a b", Some("a b")),
            ("mise exec node@20 npm@9 -- a b", Some("a b")),
            ("direnv exec . a b", Some("a b")),
            ("npx a -- b", Some("a -- b")),
            ("nohup", Some("")),
            ("command -v git", None),
            ("wsl -d x --cd y -- rm z", Some("rm z")),
            ("wsl --unregister x", None),
            ("git push", None),
            ("env -i -S \"a b\" c", Some("a b c")),
            ("nix develop .#x -c a b", Some("a b")),
            ("flock -w 5 /x a -b", Some("a -b")),
            ("flock -F /x a -b", Some("a -b")),
            ("runuser -u me -- a", Some("a")),
            ("tmux -L x new -d -s y \"a b\"", Some("a b")),
            ("tmux new -ds y \"a b\"", Some("a b")),
            ("tmux splitw -hf \"a b\"", Some("a b")),
            ("tmux send -t x -l \"a b\"", Some("a b")),
            ("tmux send -t new \"a b\"", Some("a b")),
            ("tmux ls", None),
            ("watch -de \"a b\"", Some("a b")),
            ("strace -fi -o x a b", Some("a b")),
            (
                "git submodule foreach --recursive a b",
                Some("sh -c --recursive a b"),
            ),
            ("git rebase -x \"a b\" main", Some("sh -c a b")),
            ("git bisect run a b", Some("a b")),
        ] {
            let words = split(line);
            let found = inner(&words[0], &words[1..]).map(|line| line.join(" "));
            assert_eq!(found.as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn containers_get_folders() {
        for (line, expected) in [
            ("docker run --rm alpine rm -rf /x", "rm -rf /x"),
            ("docker run -v /:/a x y", "y, /:/a"),
            ("docker run -d postgres", ""),
            ("docker run -dp 1:2 -itv /:/a x y", "y, /:/a"),
            ("docker ps", ""),
            (
                "docker run -v C:/a:/b -v c:/d -v ./e:/f:ro,z --volume=~/g:/h:z x y",
                "y, C:/a:/b ~/g:/h",
            ),
            (
                "podman run --mount type=bind,src=/a,dst=/b --mount type=volume,src=c,dst=/d x y",
                "y, /a:/b",
            ),
            ("docker run -w /a --entrypoint sh x -c y", "sh -c y in /a"),
            ("docker compose -f a.yml exec -T db psql", "psql"),
            ("docker-compose run --rm -e A=1 web x", "x"),
            ("docker container exec -it a b", "b"),
        ] {
            let words = split(line);
            let found = elsewhere(&words[0], &words[1..], &|| None).map(|(line, container)| {
                let container = container.unwrap();
                let mounts = container
                    .mounts
                    .iter()
                    .map(|(from, to)| format!("{from}:{to}"));
                let mut text = line.join(" ");
                if let Some(folder) = &container.folder {
                    text += &format!(" in {folder}");
                }
                if !container.mounts.is_empty() {
                    text += &format!(", {}", mounts.collect::<Vec<_>>().join(" "));
                }
                text
            });
            assert_eq!(found.unwrap_or_default(), expected, "{line}");
        }
    }

    #[test]
    fn sepulkit_is_found_behind_cargo() {
        for (line, folder, expected) in [
            (
                "run -p sepulkit-cli -- trust .",
                "/x",
                Some("sepulkit trust ."),
            ),
            (
                "+nightly r -q --bin=sepulkit trust -- x",
                "/x",
                Some("sepulkit trust -- x"),
            ),
            (
                "--color never run -F a -- trust",
                "/x/sepulkit-cli",
                Some("sepulkit trust"),
            ),
            (
                "run --manifest-path a/sepulkit-cli/Cargo.toml -- trust",
                "/x",
                Some("sepulkit trust"),
            ),
            (
                "run -C a/sepulkit-cli/ -- trust",
                "/x",
                Some("sepulkit trust"),
            ),
            ("run", "/x/sepulkit-cli", Some("sepulkit")),
            ("run -p other -- trust", "/x/sepulkit-cli", None),
            ("run -- trust", "/x", None),
            ("test -p sepulkit-cli trust", "/x", None),
            ("run -p", "/x", None),
        ] {
            let found = sepulkit_from_cargo(&split(line), folder).map(|line| line.join(" "));
            assert_eq!(found.as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn scripts_are_found() {
        let show = |script: Script| match script {
            Script::Text(text, given) => format!("{text} | {}", given.join(" ")),
            Script::Input(given) => format!("< {}", given.join(" ")),
            Script::File(line) => format!("file {}", line.join(" ")),
        };
        for (line, expected) in [
            (r#"bash -c "a b" x y"#, "a b | x y"),
            (r#"bash -euo pipefail -lc "a b""#, "a b | "),
            ("bash -x x.sh -c", "file x.sh -c"),
            ("bash -n x.sh", "file "),
            ("bash -s x", "< x"),
            ("bash", "< "),
        ] {
            let words = split(line);
            assert_eq!(show(bash_script(&words[1..])), expected, "{line}");
        }
        for (line, expected) in [
            ("pwsh -nop -c a b", "a b | "),
            ("powershell -ExecutionPolicy Bypass a b", "a b | "),
            ("powershell -ep Bypass -File x.ps1 a", "file x.ps1 a"),
            ("pwsh -NoProfile -Command -", "< "),
            ("pwsh -enc cgBtACAA5AA=", "rm ä | "),
            ("pwsh x.ps1 a", "file x.ps1 a"),
        ] {
            let words = split(line);
            let script = powershell_script(&words[0], &words[1..]);
            assert_eq!(show(script), expected, "{line}");
        }
    }
}
