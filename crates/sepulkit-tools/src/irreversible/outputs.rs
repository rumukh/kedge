//! What known commands write, as far as it can be told without running them.
//!
//! It matters because paths often come from another command: `rm -rf "$(mktemp -d)"`,
//! `Get-ChildItem x | Remove-Item`.

use std::path::Path;

use super::{
    Kind, Language, SOME, UNKNOWN, base64,
    files::{Parameters, found, new_items, one_of, plain, value, within},
    network,
    programs::find_option,
    rules::words,
    walk::{MOST_VALUES, Walker},
};

impl Walker<'_> {
    /// Returns one value for each thing that a program writes. `input` is what comes through the
    /// pipe.
    pub fn written(&self, name: &str, arguments: &[String], input: &[String]) -> Vec<String> {
        let arguments = &arguments[..arguments.len().min(MOST_VALUES)];
        let unknown = || vec![UNKNOWN.to_string()];
        // Whatever is made from something of the network is still from there. The arguments of a
        // method count, too, because its object is among them.
        let derived = || {
            let is_method = name.starts_with(['.', '[']);
            let given = arguments.iter().filter(|_| is_method);
            let from = input
                .iter()
                .chain(given)
                .find_map(|text| network::part_of(text));
            let from = from.or_else(|| self.loaded_text(arguments));
            from.map_or_else(unknown, |it| vec![it])
        };
        let passes_on = || {
            if input.is_empty() {
                derived()
            } else {
                input.to_vec()
            }
        };
        // Not everything any more.
        let passes_some_on =
            || -> Vec<String> { passes_on().iter().map(|item| one_of(item)).collect() };
        let paths = || Parameters::new(arguments).paths();
        let first = || -> Vec<String> { arguments.iter().take(1).cloned().collect() };
        let absolute = |paths: Vec<String>| -> Vec<String> {
            paths.iter().map(|path| self.absolute(path)).collect()
        };
        let is_bash = self.state.language == Language::Bash;
        match name {
            "echo" => {
                let is_option =
                    |argument: &&String| ["-n", "-e", "-E", "-ne"].contains(&&***argument);
                let words: Vec<&str> = arguments
                    .iter()
                    .skip_while(is_option)
                    .map(String::as_str)
                    .collect();
                let has_escapes = arguments
                    .iter()
                    .take_while(is_option)
                    .any(|it| it.contains('e'));
                let text = words.join(" ");
                vec![if has_escapes { with_lines(&text) } else { text }]
            }
            "printf" => match arguments {
                [format, values @ ..] if format.contains('%') => {
                    // The format can be there once for each value.
                    match self.spend(format.len() * values.len().max(1)) {
                        true => formatted(format, values),
                        false => unknown(),
                    }
                }
                [text, ..] => vec![with_lines(text)],
                [] => Vec::new(),
            },
            "which" => plain(arguments, ""),
            "tr" if matches!(arguments, [from, to] if from == " " && to == "\\n") => passes_on()
                .iter()
                .map(|text| text.replace(' ', "\n"))
                .collect(),
            "write-output" => arguments.to_vec(),
            "out-null" | "out-host" | "out-default" | "write-host" | "true" | "false" | "test"
            | "[" | "exit" | "return" | "wait" | "sleep" | "start-sleep" => Vec::new(),
            "pwd" | "get-location" => vec![self.state.folder.clone()],

            // Wherever these are, they're new.
            "mktemp" | "new-temporaryfile" | "[io.path]::gettempfilename" => {
                vec![format!("{}/{UNKNOWN}", self.temporary_folder())]
            }
            "[io.path]::gettemppath" => vec![format!("{}/", self.temporary_folder())],
            "[environment]::getfolderpath" => {
                let is_home = arguments
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case("userprofile"));
                let inside = if is_home { "" } else { "/\0" };
                vec![format!("{}{inside}", self.home())]
            }
            "[environment]::getenvironmentvariable" => {
                let name = arguments
                    .first()
                    .map(|name| format!("env:{}", name.to_lowercase()));
                name.map_or_else(unknown, |name| self.variable(&name))
            }

            "join-path" => {
                let parameters = Parameters::new(arguments);
                let mut parts = parameters.paths();
                parts.extend(parameters.get("childpath").map(Into::into));
                vec![parts.join("/")]
            }
            "[io.path]::combine" | "[io.path]::join" => vec![arguments.join("/")],
            "split-path" => {
                let parameters = Parameters::new(arguments);
                let is_name = parameters.has("leaf") || parameters.has("leafbase");
                let part = if is_name { file_name } else { folder_of };
                parameters.paths().iter().map(|path| part(path)).collect()
            }
            "dirname" | "[io.path]::getdirectoryname" => {
                arguments.iter().map(|path| folder_of(path)).collect()
            }
            "basename" | "[io.path]::getfilename" => arguments
                .iter()
                .take(1)
                .map(|path| file_name(path))
                .collect(),
            "realpath" | "readlink" => absolute(plain(arguments, "")),
            "cygpath" | "wslpath" => plain(arguments, ""),
            "resolve-path" | "convert-path" | "get-item" | "mkdir" if !is_bash => absolute(paths()),
            "new-item" => absolute(new_items(&Parameters::new(arguments))),
            "[io.path]::getfullpath" => absolute(arguments.to_vec()),
            "[io.directory]::getfiles"
            | "[io.directory]::getdirectories"
            | "[io.directory]::enumeratefiles" => {
                let folder = arguments
                    .first()
                    .map(|folder| format!("{folder}/{UNKNOWN}"));
                folder.map_or_else(unknown, |folder| vec![folder])
            }
            ".trim" | ".trimend" | ".tostring" => first(),
            // It's still the same text, whatever it's written in.
            ".getbytes" | ".getstring" if arguments.len() == 2 => arguments[1..].to_vec(),
            "[convert]::tobase64string" => {
                let encoded = |text: &String| match text.contains(UNKNOWN) {
                    true => text.clone(),
                    false => base64::encoded_for_powershell(text),
                };
                arguments.iter().take(1).map(encoded).collect()
            }
            "[convert]::frombase64string" => {
                let decoded = arguments.first().and_then(|text| base64::decoded(text));
                decoded.map_or_else(derived, |text| vec![text])
            }
            "base64" => {
                let given = self.texts(&plain(arguments, "-w -b -i -o"));
                let text = given.unwrap_or_else(|| input.to_vec()).join("\n");
                let options = ["-d", "-D", "--decode"];
                let is_back = options
                    .iter()
                    .any(|it| find_option(arguments, it).is_some());
                match is_back {
                    true => base64::decoded(&text).map_or_else(derived, |text| vec![text]),
                    false if text.is_empty() || text.contains(UNKNOWN) => derived(),
                    false => vec![base64::encoded(text.as_bytes())],
                }
            }
            ".getenumerator" => arguments.to_vec(),
            // An object for a file or a folder stands for its path.
            "[io.fileinfo]::new" | "[io.directoryinfo]::new" => absolute(first()),
            "new-object" => {
                let parameters = Parameters::new(arguments);
                match &*parameters.plain {
                    [kind, path, ..]
                        if ["io.fileinfo", "io.directoryinfo"]
                            .iter()
                            .any(|it| kind.to_lowercase().ends_with(it)) =>
                    {
                        absolute(vec![path.to_string()])
                    }
                    _ => unknown(),
                }
            }
            "get-process" => paths(),
            "yes" => vec![arguments.first().map_or("y", String::as_str).into()],

            "get-childitem" => {
                let parameters = Parameters::new(arguments);
                let mut are_filtered = parameters.are_filtered();
                let mut paths = parameters.paths();
                // The second one may be a pattern for names.
                if paths.len() == 2 {
                    are_filtered = true;
                    if paths[1].contains(['*', '?']) {
                        paths.pop();
                    }
                }
                if paths.is_empty() {
                    paths.push(".".into());
                }
                // They can be only names, and those mean something in the current folder.
                let names = parameters.has("name").then(|| format!("./{SOME}"));
                absolute(paths)
                    .into_iter()
                    .flat_map(|mut path| {
                        if !file_name(&path).contains(['*', '?']) {
                            path.push_str("/*");
                        }
                        if are_filtered {
                            parameters.filtered(&path)
                        } else {
                            vec![path]
                        }
                    })
                    .chain(names)
                    .collect()
            }
            "find" => found(arguments),
            "fd" => {
                let folders = plain(arguments, "-e -E -t -d --extension --exclude --type");
                let mut folders: Vec<String> = folders.into_iter().skip(1).collect();
                if folders.is_empty() {
                    folders.push(".".into());
                }
                let inside = folders.iter().map(|folder| format!("{folder}/{UNKNOWN}"));
                inside.collect()
            }
            "ls" => {
                // Only the names, unless a pattern has given more than that.
                let mut names = vec![format!("./{UNKNOWN}")];
                names.extend(arguments.iter().filter(|it| it.contains('*')).cloned());
                names
            }
            "git" => self.written_by_git(arguments),

            "cat" if let Some(texts) = self.texts(&plain(arguments, "")) => texts,
            "get-content" if let Some(texts) = self.texts(&paths()) => {
                let is_whole = Parameters::new(arguments).has("raw");
                let lines = || texts.iter().flat_map(|text| text.lines());
                match is_whole || lines().count() > MOST_VALUES {
                    true => texts,
                    false => lines().map(Into::into).collect(),
                }
            }
            "cat" | "get-content" | "tee" | "tee-object" | "sort-object" | "get-unique"
            | "out-string" | "sort" | "uniq" | "tac" | "column" | "shuf" => passes_on(),
            // The names of files that have something in them, or of all.
            "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack"
                if [
                    "-l",
                    "-L",
                    "--files-with-matches",
                    "--files-without-match",
                    "--files",
                ]
                .iter()
                .any(|it| find_option(arguments, it).is_some()) =>
            {
                let given = plain(
                    arguments,
                    "-e -f -A -B -C -m -g -t --include --exclude --glob",
                );
                let has_none = ["-e", "--files"];
                let has_none = has_none
                    .iter()
                    .any(|it| find_option(arguments, it).is_some());
                let is_pattern = usize::from(!has_none);
                let mut places: Vec<String> = given.into_iter().skip(is_pattern).collect();
                if places.is_empty() {
                    places.push(".".into());
                }
                places.iter().map(|place| within(place, SOME)).collect()
            }
            // Each match knows the path of its file.
            "select-string" => {
                let parameters = Parameters::new(arguments);
                let named = parameters.get("path").into_iter();
                let given = named.chain(parameters.plain.get(1).copied());
                let given = given.map(Into::into).collect::<Vec<_>>();
                match given.is_empty() {
                    true => passes_some_on(),
                    false => absolute(given),
                }
            }
            "where-object" | "select-object" | "grep" | "egrep" | "fgrep" | "rg" | "head"
            | "tail" | "sed" | "awk" | "tr" | "cut" => passes_some_on(),
            _ => derived(),
        }
    }

    fn written_by_git(&self, arguments: &[String]) -> Vec<String> {
        let folder = value(arguments, &["-C"]).unwrap_or_else(|| ".".into());
        match *words("git", arguments) {
            ["rev-parse", ..] => {
                let has = |option: &str| arguments.iter().any(|argument| argument == option);
                let root = self.repository(&self.absolute(&folder));
                if has("--show-toplevel") {
                    vec![root]
                } else if has("--git-dir") || has("--absolute-git-dir") || has("--git-common-dir") {
                    vec![format!("{root}/.git")]
                } else {
                    vec![UNKNOWN.into()]
                }
            }
            ["ls-files" | "diff" | "status" | "clean" | "grep", ..] => {
                vec![format!("{folder}/{UNKNOWN}")]
            }
            _ => vec![UNKNOWN.into()],
        }
    }

    /// The folder of the repository that a folder is in.
    fn repository(&self, folder: &str) -> String {
        if !folder.contains(UNKNOWN) {
            for folder in Path::new(folder).ancestors() {
                let found = self.places.look(&folder.join(".git"));
                if found.kind != Kind::Nothing {
                    return folder.to_string_lossy().into();
                }
            }
        }
        folder.into()
    }

    pub(super) fn temporary_folder(&self) -> String {
        let folder = ["TMPDIR", "TEMP", "TMP"]
            .iter()
            .find_map(|name| (self.situation.variable)(name));
        let folder = folder.unwrap_or_else(|| "/tmp".into());
        folder.trim_end_matches(['/', '\\']).into()
    }
}

/// `printf 'rm %s\n' a b` goes through the text once more for each value that's left.
fn formatted(format: &str, values: &[String]) -> Vec<String> {
    let parts: Vec<&str> = format.split('%').collect();
    let values = match values {
        [] => &[String::new()],
        values => values,
    };
    let texts = values.chunks(parts.len() - 1).map(|values| {
        let mut text = parts[0].to_owned();
        let mut values = values.iter();
        for part in &parts[1..] {
            // `%-5s`
            let end = part
                .find(char::is_alphabetic)
                .map_or(part.len(), |at| at + 1);
            text.push_str(values.next().map_or("", String::as_str));
            text.push_str(part.get(end..).unwrap_or_default());
        }
        with_lines(&text).trim_end_matches('\n').to_owned()
    });
    texts.collect()
}

/// What `\n` means in some texts.
fn with_lines(text: &str) -> String {
    text.replace("\\n", "\n").replace("\\t", "\t")
}

fn folder_of(path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    if file_name(path).contains(UNKNOWN) {
        // That could have any number of parts.
        return path.into();
    }
    match path.rfind(['/', '\\']) {
        Some(0) => "/".into(),
        Some(end) => path[..end].into(),
        None => ".".into(),
    }
}

fn file_name(path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next();
    name.unwrap_or_default().into()
}
