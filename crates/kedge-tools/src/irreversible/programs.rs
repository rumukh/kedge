//! What has to be known about programs to find the one that does the work: other names, and
//! programs that only run others.

use super::Language;

pub fn is_option(argument: &str) -> bool {
    argument.len() > 1 && argument.starts_with('-')
}

/// Finds an option, also with a value as in `--option=value`, and among others as in `-xyz`.
/// Returns it as it was given.
pub fn find_option<'a>(arguments: &'a [String], option: &str) -> Option<&'a str> {
    let mut arguments = arguments.iter().peekable();
    while let Some(argument) = arguments.next() {
        let is_it = if let Some((name, value)) = option.split_once('=') {
            argument == option
                || argument == name && arguments.peek().is_some_and(|next| *next == value)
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
    if name.starts_with("python") || name == "py" {
        return "python".into();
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

const ALIASES: &[(&str, &str)] = &[
    ("rm del erase rd rmdir ri", "remove-item"),
    ("cp copy cpi", "copy-item"),
    ("mv move mi", "move-item"),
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
    ("sort", "sort-object"),
    ("tee", "tee-object"),
    ("iex", "invoke-expression"),
    ("icm", "invoke-command"),
    ("saps start", "start-process"),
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
];

/// Programs that do nothing to the files that are given to them.
pub fn only_reads(name: &str) -> bool {
    const READING: &str = "cat less more head tail ls stat file wc grep egrep fgrep rg diff cmp \
         cd echo printf test [ md5sum sha256sum realpath readlink dirname basename tree bat jq \
         get-content get-childitem get-item select-string test-path resolve-path convert-path \
         join-path split-path set-location push-location get-acl get-filehash write-output \
         write-host format-hex compare-object";
    READING.split_whitespace().any(|reading| reading == name)
        || name.starts_with("[io.path]::")
        || name.starts_with("[io.file]::read")
        || name.starts_with("[io.file]::exists")
}

/// Programs that run another one. After the names comes the word that has to follow, if any, and
/// the options that take a value.
const WRAPPERS: &[(&str, &str, &str)] = &[
    (
        "sudo doas gsudo",
        "",
        "-u -g -p -C -D -h -r -t -T -U --user --group --chdir",
    ),
    ("env cross-env", "", "-u -C --unset --chdir"),
    (
        "command builtin exec nohup setsid winpty busybox caffeinate corepack",
        "",
        "-a",
    ),
    (
        "time nice ionice",
        "",
        "-n -c -f -o --adjustment --class --format --output",
    ),
    ("timeout gtimeout", "", "-s -k --signal --kill-after"),
    (
        "stdbuf strace ltrace watch",
        "",
        "-i -o -e -n -p --interval",
    ),
    (
        "xargs",
        "",
        "-I -n -P -L -d -a -E -s --max-args --max-procs --delimiter --arg-file",
    ),
    ("parallel", "", "-j --jobs"),
    (
        "npx bunx pnpx uvx",
        "",
        "-p --package --from --with --python",
    ),
    (
        "npm pnpm yarn bun",
        "exec|dlx|x",
        "-p --package -C --dir --filter -F -w --workspace",
    ),
    (
        "uv poetry pdm hatch pipenv rye pixi pipx",
        "run",
        "--with --python -p --package --from",
    ),
    (
        "doppler op infisical aws-vault",
        "run|exec",
        "-p -c --env --project --config --env-file",
    ),
    ("bundle", "exec", ""),
    ("conda mamba micromamba", "run", "-n -p --name --prefix"),
    ("mise asdf volta fnm", "exec|run|x", "--using"),
    ("systemd-run", "", "-u -p --unit --property --slice"),
    ("dotenv direnv", "exec|--", "-e -f"),
    ("wsl", "", "-d -u --distribution --user --cd --shell-type"),
    ("ssh", "", SSH_VALUES),
];
const SSH_VALUES: &str = "-B -b -c -D -E -e -F -I -i -J -L -l -m -O -o -p -Q -R -S -W -w";

/// If a program only runs another one, returns that with its arguments.
pub fn inner<'a>(name: &str, arguments: &'a [String]) -> Option<&'a [String]> {
    if name == "python" {
        let module = arguments.iter().position(|argument| argument == "-m")?;
        return Some(&arguments[module + 1..]);
    }
    let (_, word, values) = WRAPPERS
        .iter()
        .find(|(names, ..)| names.split(' ').any(|wrapper| wrapper == name))?;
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
    let mut rest = arguments;
    let mut word = Some(*word).filter(|word| !word.is_empty());
    let mut has_limit = name.ends_with("timeout");
    while let [first, others @ ..] = rest {
        if word.is_some_and(|word| word.split('|').any(|word| word == first)) {
            word = None;
        } else if values.split(' ').any(|option| option == first) {
            rest = others.get(1..).unwrap_or_default();
            continue;
        } else if is_option(first) || first.contains('=') {
            // `env A=B program` as well. No program has such a name.
        } else if word.is_some() {
            return None;
        } else if has_limit {
            has_limit = false;
        } else {
            break;
        }
        rest = others;
    }
    word.is_none().then_some(rest)
}

/// Where the script for a shell is.
#[derive(Debug, PartialEq)]
pub enum Script {
    Text(String),
    /// It comes through the pipe.
    Input,
    /// Nobody looks into it.
    File,
}

pub fn bash_script(arguments: &[String]) -> Script {
    let mut rest = arguments;
    let mut is_text = false;
    while let [first, others @ ..] = rest {
        if !first.starts_with(['-', '+']) {
            break;
        }
        rest = others;
        if first.starts_with("--") {
            continue;
        }
        is_text |= first.contains('c');
        // `-euo pipefail`
        if first.ends_with(['o', 'O']) {
            rest = others.get(1..).unwrap_or_default();
        }
    }
    match rest {
        [text, ..] if is_text => Script::Text(text.clone()),
        [] => Script::Input,
        _ => Script::File,
    }
}

pub fn powershell_script(name: &str, arguments: &[String]) -> Script {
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
            return Script::Input;
        } else if is("command") {
            break;
        } else if is("encodedcommand") || option == "ec" {
            let code = others.first().and_then(|code| from_base64(code));
            return code.map_or(Script::File, Script::Text);
        } else if is("file") {
            return Script::File;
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
        [] => Script::Input,
        [only] if only == "-" => Script::Input,
        // Without an option, PowerShell 7 takes it for a file and the old one for a command.
        [first, ..] if name == "pwsh" && first.to_lowercase().ends_with(".ps1") => Script::File,
        _ => Script::Text(rest.join(" ")),
    }
}

/// Reads the script of `-EncodedCommand`, which is UTF-16 in Base64.
fn from_base64(code: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut bits = 0_u32;
    let mut count = 0;
    for byte in code.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    let (pairs, _) = bytes.as_chunks();
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16(&units).ok()
}

/// Takes the arguments of `Start-Process` apart. Returns a program with its arguments, and the
/// folder that it starts in.
pub fn started(arguments: &[String]) -> (Vec<String>, Option<&str>) {
    let mut program = None;
    let mut given = Vec::new();
    let mut folder = None;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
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
            ("env -i A=1 B= rm x", Some("rm x")),
            ("timeout -k 5 10m rm -f x", Some("rm -f x")),
            ("npx --yes rimraf x", Some("rimraf x")),
            ("pnpm --filter a exec rimraf x", Some("rimraf x")),
            ("pnpm install", None),
            ("uv run --with x twine upload", Some("twine upload")),
            ("python -m twine upload", Some("twine upload")),
            ("python x.py", None),
            ("nohup", Some("")),
            ("command -v git", None),
            ("wsl -d x --cd y -- rm z", Some("rm z")),
            ("wsl --unregister x", None),
            ("git push", None),
        ] {
            let words = split(line);
            let found = inner(&words[0], &words[1..]).map(|inner| inner.join(" "));
            assert_eq!(found.as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn scripts_are_found() {
        let text = |text: &str| Script::Text(text.into());
        for (line, expected) in [
            (r#"bash -c "a b" x"#, text("a b")),
            (r#"bash -euo pipefail -lc "a b""#, text("a b")),
            ("bash x.sh -c", Script::File),
            ("bash -s", Script::Input),
        ] {
            let words = split(line);
            assert_eq!(bash_script(&words[1..]), expected, "{line}");
        }
        for (line, expected) in [
            ("pwsh -nop -c a b", text("a b")),
            ("powershell -ExecutionPolicy Bypass a b", text("a b")),
            ("powershell -ep Bypass -File x.ps1", Script::File),
            ("pwsh -NoProfile -Command -", Script::Input),
            ("pwsh -enc cgBtACAA5AA=", text("rm ä")),
            ("pwsh x.ps1", Script::File),
        ] {
            let words = split(line);
            assert_eq!(
                powershell_script(&words[0], &words[1..]),
                expected,
                "{line}"
            );
        }
        assert_eq!(from_base64("not base64!"), None);
    }
}
