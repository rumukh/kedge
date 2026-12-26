//! What known commands write, as far as it can be told without running them.
//!
//! It matters because paths often come from another command: `rm -rf "$(mktemp -d)"`,
//! `Get-ChildItem x | Remove-Item`.

use std::path::Path;

use super::{
    Kind, Language, UNKNOWN,
    files::{Parameters, found, plain, value},
    rules::words,
    walk::{MOST, Walker},
};

impl Walker<'_> {
    /// Returns one value for each thing that a program writes. `input` is what comes through the
    /// pipe.
    pub fn written(&self, name: &str, arguments: &[String], input: &[String]) -> Vec<String> {
        let arguments = &arguments[..arguments.len().min(MOST)];
        let unknown = || vec![UNKNOWN.to_string()];
        let passes_on = || {
            if input.is_empty() {
                unknown()
            } else {
                input.to_vec()
            }
        };
        // `./*` was everything in the folder, and now it's something in there.
        let passes_some_on = || -> Vec<String> {
            let some = passes_on()
                .into_iter()
                .map(|item| match item.strip_suffix("/*") {
                    Some(folder) => format!("{folder}/{UNKNOWN}"),
                    None => item,
                });
            some.collect()
        };
        let paths = || Parameters::new(arguments).paths();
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
                vec![words.join(" ")]
            }
            "printf" => match arguments {
                [format, values @ ..] if format.contains('%') => values.to_vec(),
                [text, ..] => vec![text.clone()],
                [] => Vec::new(),
            },
            "write-output" => arguments.to_vec(),
            "out-null" | "out-host" | "out-default" | "write-host" | "true" | "false" | "test"
            | "[" | "exit" | "return" | "wait" | "sleep" | "start-sleep" => Vec::new(),
            "pwd" | "get-location" => vec![self.state.folder.clone()],

            "mktemp" => vec![self.temporary_name(arguments)],
            "new-temporaryfile" | "[io.path]::gettempfilename" => {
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
            "resolve-path" | "convert-path" | "get-item" | "new-item" | "mkdir" if !is_bash => {
                absolute(paths())
            }
            "[io.path]::getfullpath" => absolute(arguments.to_vec()),
            "[io.directory]::getfiles"
            | "[io.directory]::getdirectories"
            | "[io.directory]::enumeratefiles" => {
                let folder = arguments
                    .first()
                    .map(|folder| format!("{folder}/{UNKNOWN}"));
                folder.map_or_else(unknown, |folder| vec![folder])
            }
            ".trim" | ".trimend" | ".tostring" => arguments.iter().take(1).cloned().collect(),

            "get-childitem" => {
                let parameters = Parameters::new(arguments);
                let mut end = '*';
                if ["filter", "include", "exclude"]
                    .iter()
                    .any(|name| parameters.get(name).is_some())
                {
                    end = UNKNOWN;
                }
                let mut paths = parameters.paths();
                // The second one may be a pattern for names.
                if paths.len() == 2 {
                    end = UNKNOWN;
                    if paths[1].contains(['*', '?']) {
                        paths.pop();
                    }
                }
                if paths.is_empty() {
                    paths.push(".".into());
                }
                absolute(paths)
                    .into_iter()
                    .map(|path| {
                        if file_name(&path).contains(['*', '?']) {
                            path
                        } else {
                            format!("{path}/{end}")
                        }
                    })
                    .collect()
            }
            "find" => found(arguments),
            "fd" | "fdfind" => {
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

            "cat" | "get-content" | "tee" | "tee-object" | "sort-object" | "get-unique"
            | "out-string" | "sort" | "uniq" | "tac" | "column" | "shuf" => passes_on(),
            "where-object" | "select-object" | "grep" | "egrep" | "fgrep" | "rg" | "head"
            | "tail" | "sed" | "gsed" | "awk" | "gawk" | "tr" | "cut" => passes_some_on(),
            _ => unknown(),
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
                let found = (self.situation.look)(&folder.join(".git"));
                if found.kind != Kind::Nothing {
                    return folder.to_string_lossy().into();
                }
            }
        }
        folder.into()
    }

    /// What `mktemp` writes.
    fn temporary_name(&self, arguments: &[String]) -> String {
        let folder = value(arguments, &["-p", "--tmpdir"]).filter(|folder| !folder.is_empty());
        let in_folder = folder.is_some() || arguments.iter().any(|argument| argument == "-t");
        let folder = folder.unwrap_or_else(|| self.temporary_folder());
        match plain(arguments, "-p --suffix").first() {
            Some(name) => {
                let name = name.replace("XXX", &UNKNOWN.to_string());
                if in_folder {
                    format!("{folder}/{name}")
                } else {
                    name
                }
            }
            None => format!("{folder}/{UNKNOWN}"),
        }
    }

    fn temporary_folder(&self) -> String {
        let folder = ["TMPDIR", "TEMP", "TMP"]
            .iter()
            .find_map(|name| (self.situation.variable)(name));
        // Bash on Windows has a folder of its own.
        let is_here = self.state.language != Language::Bash || cfg!(unix);
        let folder = folder.filter(|_| is_here && !self.state.is_remote);
        let folder = folder.unwrap_or_else(|| "/tmp".into());
        folder.trim_end_matches(['/', '\\']).into()
    }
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
