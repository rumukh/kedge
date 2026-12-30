//! What a command gets from the network.
//!
//! If something runs as soon as it has arrived, nobody has looked at it: not the user, and not even the
//! agent, which may only have read on some page that this is how it's done. So that's a question.
//! Whatever only uses what has come is free, and so are package managers.
//!
//! A value from the network is unknown like many others, but behind [`UNKNOWN`] it has a mark that
//! stands for its computer. So it can go through pipes, variables and files, and still says where it's
//! from when it gets to a shell.

use std::net::Ipv4Addr;

use super::{
    UNKNOWN,
    files::{Parameters, harms, plain, value, values, within},
    programs::{self, find_option},
    rules::{addresses, computer, is_private, words},
};

/// Unicode keeps these for programs, so no text has them.
const MARKS: std::ops::RangeInclusive<char> = '\u{fdd0}'..='\u{fdef}';
/// How many computers can have a mark of their own.
pub const MOST: usize = 32;

/// What comes from the network with one command.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    /// The computer that it comes from. It's empty if only running the command would tell.
    pub computer: String,
    /// Where it is from then on. If that's nowhere, the program writes it.
    pub files: Vec<String>,
}

/// A value from the computer with this number.
pub fn from(number: usize) -> String {
    let mark = MARKS.clone().nth(number.min(MOST - 1));
    [UNKNOWN].into_iter().chain(mark).collect()
}

/// The number of the computer from which all of a text has come, or its first part.
pub fn number_of(text: &str) -> Option<usize> {
    let mut start = text.trim_start().chars();
    let mark = start.next().filter(|it| *it == UNKNOWN).and(start.next())?;
    let number = u32::from(mark).checked_sub(u32::from(*MARKS.start()))?;
    MARKS.contains(&mark).then_some(number as usize)
}

/// If any part of a text comes from the network, only that part.
pub fn part_of(text: &str) -> Option<String> {
    let mut starts = text.match_indices(UNKNOWN);
    starts.find_map(|(at, _)| number_of(&text[at..])).map(from)
}

pub fn is_mark(char: char) -> bool {
    MARKS.contains(&char)
}

/// Returns that if a program is made for getting something.
pub fn loaded(name: &str, arguments: &[String]) -> Option<Loaded> {
    let parameters = Parameters::new(arguments);
    let has = |option| find_option(arguments, option).is_some();
    let with_scheme = || arguments.iter().filter(|it| it.contains("://"));
    let addresses: Vec<&str> = match name {
        "certutil" if !has("-urlcache") => return None,
        "bitsadmin" if !has("/transfer") => return None,
        "aria2c" | "certutil" | "bitsadmin" | "lynx" | "w3m" => {
            with_scheme().map(String::as_str).collect()
        }
        // The object comes first.
        ".downloadstring"
        | ".downloaddata"
        | ".downloadfile"
        | ".downloadstringtaskasync"
        | ".downloadfiletaskasync"
        | ".getstringasync"
        | ".getbytearrayasync" => arguments.iter().skip(1).take(1).map(|it| &**it).collect(),
        "start-bitstransfer" => {
            let source = parameters.get("source");
            let source = source.or_else(|| parameters.plain.first().copied());
            source.into_iter().collect()
        }
        "nc" | "ncat" | "netcat" => words(name, arguments).into_iter().take(1).collect(),
        "gh" => match *words(name, arguments) {
            ["api", ..] | ["gist", "view", ..] => vec!["github.com"],
            ["release", "download", ..] if has("-O") || has("--output") => vec!["github.com"],
            _ => return None,
        },
        "sepulkit" => match *words(name, arguments) {
            ["web", address, ..] => vec![address],
            _ => return None,
        },
        _ => addresses(name, arguments)?,
    };
    let computers: Vec<_> = addresses.iter().map(|it| computer_in(it)).collect();
    let is_unclear = || arguments.iter().any(|argument| argument.contains(UNKNOWN));
    let computer = match &*computers {
        [] if !is_unclear() => return None,
        [] => "",
        computers => computers.iter().find(|computer| !is_own(computer))?,
    };

    let from_address = |folder: &str| -> Vec<String> {
        let paths = addresses.iter().filter_map(|address| {
            let path = address.split(['?', '#']).next()?;
            let (_, path) = path.split_once("://").unwrap_or(("", path));
            let (_, name) = path.rsplit_once('/')?;
            (!name.is_empty()).then(|| within(folder, name))
        });
        paths.collect()
    };
    let folder = |options: &[&str]| value(arguments, options).unwrap_or_else(|| ".".into());
    let mut files = match name {
        "curl" | "curlie" | "http" | "https" | "xh" => {
            let folder = folder(&["--output-dir"]);
            let mut files = values(arguments, &["-o", "--output"]);
            if folder != "." {
                files = files.iter().map(|file| within(&folder, file)).collect();
            }
            let has_its_name = ["-O", "--remote-name", "--remote-name-all"];
            if name.starts_with("curl") && has_its_name.into_iter().any(has) {
                files.extend(from_address(&folder));
            }
            files
        }
        "wget" => {
            // `-qO-`
            let is_shown = |it: &String| it.starts_with('-') && it.ends_with("O-");
            match values(arguments, &["-O", "--output-document"]) {
                _ if arguments.iter().any(is_shown) => Vec::new(),
                files if !files.is_empty() => files,
                _ => from_address(&folder(&["-P", "--directory-prefix"])),
            }
        }
        "aria2c" => match value(arguments, &["-o", "--out"]) {
            Some(file) => vec![within(&folder(&["-d", "--dir"]), &file)],
            None => from_address(&folder(&["-d", "--dir"])),
        },
        "gh" => values(arguments, &["-O", "--output"]),
        // The file comes behind the address.
        "certutil" | "bitsadmin" => {
            let mut rest = arguments.iter().skip_while(|it| !it.contains("://"));
            rest.nth(1).cloned().into_iter().collect()
        }
        _ => {
            let written = harms(name, arguments, &[]).into_iter();
            written.map(|(_, file)| file).collect()
        }
    };
    if files.iter().any(|file| file == "-") {
        files.clear();
    }
    let is_known = !computer.contains(UNKNOWN);
    Some(Loaded {
        computer: if is_known { computer } else { "" }.into(),
        files,
    })
}

/// The folder in which a program puts what's in an archive or in a repository.
pub fn unpacked(name: &str, arguments: &[String]) -> Option<String> {
    let parameters = Parameters::new(arguments);
    let here = || ".".to_owned();
    match name {
        "tar" if programs::unpacks(name, arguments) => {
            Some(value(arguments, &["-C", "--directory"]).unwrap_or_else(here))
        }
        "unzip" => Some(value(arguments, &["-d"]).unwrap_or_else(here)),
        "7z" if programs::unpacks(name, arguments) => {
            Some(value(arguments, &["-o"]).unwrap_or_else(here))
        }
        "expand-archive" => {
            let to = parameters.get("destination").map(Into::into);
            let mut paths = parameters.paths().into_iter();
            let archive = paths.next()?;
            // It gets the name of the archive.
            let own = || {
                let name = archive.rsplit(['/', '\\']).next()?;
                Some(within(".", name.strip_suffix(".zip")?))
            };
            to.or_else(|| paths.next()).or_else(own)
        }
        "[io.compression.zipfile]::extracttodirectory" => arguments.get(1).cloned(),
        "gh" if downloads(arguments) => {
            let has_name = ["-O", "--output"].map(|it| find_option(arguments, it));
            let folder = value(arguments, &["-D", "--dir"]).unwrap_or_else(here);
            has_name.iter().all(Option::is_none).then_some(folder)
        }
        "git" | "gh" => {
            let (address, folder) = cloned(name, arguments)?;
            let own = || {
                let name = address.trim_end_matches('/').rsplit(['/', ':']).next();
                name.map(|name| within(".", name.trim_end_matches(".git")))
            };
            folder.or_else(own)
        }
        _ => None,
    }
}

/// `gh release download`. What `gh run download` gets, the user's own repository has built, unless it's
/// told another one.
fn downloads(arguments: &[String]) -> bool {
    match *words("gh", arguments) {
        ["release", "download", ..] => true,
        ["run", "download", ..] => ["-R", "--repo"]
            .iter()
            .any(|it| find_option(arguments, it).is_some()),
        _ => false,
    }
}

/// After this, nothing in the folder comes straight from the network any more: a program has made it, or
/// one was in there that runs what's in there without being told any file. One that only gets packages
/// doesn't.
pub fn built(name: &str, arguments: &[String]) -> Option<String> {
    let words = words(name, arguments);
    let verb = words.first().copied().unwrap_or_default();
    let is = |verbs: &str| verbs.split(' ').any(|it| it == verb);
    let has = |option| find_option(arguments, option).is_some();
    // `pip install -e .`
    let is_about_folder = || {
        const VALUES: &str = "-r --requirement -c --constraint -t --target --prefix -i -f";
        let given = plain(arguments, VALUES).into_iter();
        let mut given = given.chain(values(arguments, &["-e", "--editable"]));
        given.any(|it| it.starts_with('.'))
    };
    let runs = match name {
        "venv" | "virtualenv" => {
            return plain(arguments, "-p --python --prompt").into_iter().next();
        }
        "uv" if verb == "venv" => return Some((*words.get(1).unwrap_or(&".venv")).into()),
        "pip" | "pip3" => is("install") && is_about_folder(),
        "uv" => is("pip") && is_about_folder(),
        // With a name behind it, they only get that package.
        "npm" | "pnpm" | "yarn" | "bun" if words.len() < 2 && !has("-g") && !has("--global") => {
            is("install i ci run test start build") || name == "yarn" && words.is_empty()
        }
        "npm" | "pnpm" | "yarn" | "bun" => is("run"),
        "go" => is("build run test generate"),
        "cargo" | "dotnet" | "swift" | "zig" => is("build b run r test t bench publish"),
        "composer" | "bundle" => is("install update exec run-script"),
        "make" | "just" | "task" | "rake" | "cmake" | "ninja" | "meson" | "mvn" | "gradle"
        | "msbuild" | "mix" | "tox" | "nox" => !programs::makes_nothing(name, arguments),
        _ => false,
    };
    runs.then(|| ".".into())
}

/// The repository that a program gets, and the folder for it if it's named.
fn cloned(name: &str, arguments: &[String]) -> Option<(String, Option<String>)> {
    const VALUES: &str = "-b --branch -o --origin -c --config -j --jobs -u --upload-pack --depth \
         --filter --reference --reference-if-able --separate-git-dir --template --shallow-since \
         --shallow-exclude --upstream-remote-name";
    let words = words(name, arguments);
    let is_it = match name {
        "git" => words.first() == Some(&"clone"),
        _ => words.starts_with(&["repo", "clone"]),
    };
    let at = arguments.iter().position(|it| it == "clone");
    let at = at.filter(|_| is_it)?;
    let mut given = plain(&arguments[at + 1..], VALUES).into_iter();
    Some((given.next()?, given.next()))
}

/// The computer from which a program gets a whole repository.
pub fn cloned_from(name: &str, arguments: &[String]) -> Option<String> {
    if !["git", "gh"].contains(&name) {
        return None;
    } else if name == "gh" && downloads(arguments) {
        return Some("github.com".into());
    }
    let (address, _) = cloned(name, arguments)?;
    let computer = match address.split_once("://") {
        _ if name == "gh" => "github.com",
        Some(("file", _)) => return None,
        Some(_) => &computer_in(&address),
        // `git@a.example:me/x`, but not `C:/x`
        None => {
            let (start, _) = address.split_once(':')?;
            let name = start.rsplit('@').next()?;
            Some(name).filter(|name| name.len() > 1)?
        }
    };
    let is_far = !is_own(computer) && !computer.contains(['/', '\\', UNKNOWN]);
    is_far.then(|| computer.into())
}

/// The computer in an address. Most programs also take it with one slash or with backslashes.
fn computer_in(address: &str) -> String {
    let address = address.replace('\\', "/");
    let (kind, rest) = address.split_once(":/").unwrap_or_default();
    let is_web = |it: &&str| it.eq_ignore_ascii_case(kind);
    match ["http", "https", "ftp"].iter().any(is_web) {
        true => computer(&format!(
            "{kind}://{}",
            rest.strip_prefix('/').unwrap_or(rest)
        ))
        .into(),
        false => computer(&address).into(),
    }
}

/// The computer with a folder that everybody can use, as in `//a.example/x` or `//a.example@SSL/x`.
pub fn shared_from(path: &str) -> Option<&str> {
    let name = path.strip_prefix("//")?.split(['/', '@']).next()?;
    // Code can begin with a comment: `// Only shows x.`
    let is_name = name.starts_with(char::is_alphanumeric)
        && name.contains('.')
        && name
            .chars()
            .all(|it| it.is_alphanumeric() || "-_.".contains(it));
    (is_name && !is_own(name)).then_some(name)
}

/// Whether a computer belongs to the user, as far as its name says that. Only in the own network, one
/// has a name without a dot, but `1249763844` is an address. Tailscale has its own addresses. Its names
/// say nothing, because it can show a computer to everybody.
fn is_own(computer: &str) -> bool {
    let is_shared = |it: Ipv4Addr| it.octets()[0] == 100 && it.octets()[1] & 0xc0 == 64;
    let is_plain = |it: char| it.is_ascii_alphanumeric() || "-_".contains(it);
    let is_name = computer.starts_with(|it: char| it.is_ascii_alphabetic());
    is_private(computer)
        || is_name && computer.chars().all(is_plain)
        || computer.parse().is_ok_and(is_shared)
}

/// The files among the arguments that a program runs or installs. Package managers get theirs
/// themselves, but they also take one that's already there.
pub fn started_files(name: &str, arguments: &[String]) -> Vec<String> {
    const STARTING: &str = "msiexec add-appxpackage add-appxprovisionedpackage installer cscript \
         wscript mshta regsvr32 rundll32 import-module add-type [reflection.assembly]::loadfrom \
         [reflection.assembly]::loadfile";
    let has = |options: &[&str]| {
        let mut options = options.iter();
        options.any(|option| find_option(arguments, option).is_some())
    };
    let starts = match name {
        "java" => return values(arguments, &["-jar", "-cp", "-classpath"]),
        "start-process" => return programs::started(arguments).0.into_iter().take(1).collect(),
        // Another program opens it.
        "open" if has(&["-a", "-b", "-e", "-t", "-R"]) => return Vec::new(),
        _ if opens(name) => {
            // `start "" /wait x.exe`
            let is_option =
                |it: &&String| it.is_empty() || it.starts_with('-') || it.rfind('/') == Some(0);
            let mut given = arguments.iter().filter(|it| !is_option(it));
            return given.next().cloned().into_iter().collect();
        }
        "dpkg" => has(&["-i", "--install", "--unpack"]),
        "rpm" => installs_rpm(arguments),
        "pacman" => has(&["-U", "--upgrade"]),
        "apt" | "apt-get" | "dnf" | "yum" | "zypper" => installs(name, arguments),
        _ => STARTING.split_whitespace().any(|it| it == name),
    };
    let given = arguments.iter().filter(|_| starts);
    given.cloned().collect()
}

/// Whether a program takes a word without a folder for a file in the current one, as in
/// `msiexec /i setup.msi`. `apt install python3.13` is something else.
pub fn is_word_a_file(name: &str, word: &str) -> bool {
    const OTHERS: &str = "apt apt-get dnf yum zypper pacman import-module add-type";
    let has_ending = word.contains('.') && !word.starts_with(['.', '-', '/']);
    let is_word = has_ending && !word.contains(['/', '\\', ':']);
    is_word && !OTHERS.split(' ').any(|it| it == name)
}

/// Whether a program opens whatever it gets. What can run does so then.
pub fn opens(name: &str) -> bool {
    const OPENING: &str = "start-process invoke-item [diagnostics.process]::start explorer start open \
         xdg-open";
    OPENING.split(' ').any(|it| it == name)
}

/// `apt install` and `yum localinstall`
fn installs(name: &str, arguments: &[String]) -> bool {
    words(name, arguments)
        .iter()
        .any(|it| it.ends_with("install"))
}

/// `rpm -Uvh`, but not `rpm -qip` or `rpm --import`
fn installs_rpm(arguments: &[String]) -> bool {
    let is_it = |it: &String| {
        it.starts_with(['-']) && it[1..].starts_with(['i', 'U', 'F'])
            || ["--install", "--upgrade", "--freshen"].contains(&&**it)
    };
    arguments.iter().any(is_it)
}

/// The computer from which a program gets what it runs, if that's among its arguments.
pub fn started_from(name: &str, arguments: &[String]) -> Option<String> {
    let is_address = |it: &&String| it.contains("http:/") || it.contains("https:/");
    let address = arguments.iter().find(is_address)?;
    let is_it = match name {
        "deno" | "uv" | "pipx" => words(name, arguments).starts_with(&["run", address]),
        "msiexec" | "mshta" | "regsvr32" | "add-appxpackage" => true,
        "rpm" => installs_rpm(arguments),
        "dnf" | "yum" | "zypper" => installs(name, arguments),
        _ => false,
    };
    // `/i:https://a.example/x`
    let at = address.find("http").filter(|_| is_it)?;
    Some(computer_in(&address[at..])).filter(|computer| !is_own(computer))
}

/// Whether a program shows a file with this name, and doesn't run it.
pub fn is_document(file: &str) -> bool {
    const ENDS: &str = "html htm pdf png jpg jpeg gif svg webp bmp ico txt md csv tsv json xml yaml \
         yml log zip tar gz tgz 7z rar mp3 mp4 wav avi mov docx xlsx pptx rtf odt epub sln slnx \
         csproj xcodeproj xcworkspace code-workspace ipynb";
    let end = file.rsplit_once('.').map(|(_, end)| end.to_lowercase());
    end.is_some_and(|end| ENDS.split_whitespace().any(|it| it == end))
}

#[cfg(test)]
mod tests {
    use super::{Loaded, cloned_from, from, loaded, number_of, part_of, unpacked};
    use crate::irreversible::programs::split;

    #[test]
    fn downloads_are_known() {
        for (line, expected) in [
            ("curl -fsSL https://a.example/x.sh", Some("a.example")),
            ("curl -fsSL a.example/x.sh", Some("a.example")),
            (
                "curl -sLo b.sh https://me@a.example:80/x.sh?y",
                Some("a.example b.sh"),
            ),
            (
                "curl -LO https://a.example/x/b.tgz",
                Some("a.example ./b.tgz"),
            ),
            (
                "curl --output-dir c -o b https://a.example",
                Some("a.example c/b"),
            ),
            (
                "curl https://a.example -o b https://c.example -o d",
                Some("a.example b d"),
            ),
            ("curl -o - https://a.example/x", Some("a.example")),
            ("curl http://localhost:3000/x.sh", None),
            ("curl http://192.168.1.2/x.sh", None),
            ("curl --version", None),
            ("curl \0", Some("")),
            ("curl \0/x.sh", Some("")),
            ("curl https://\0/x.sh", Some("")),
            ("wget -qO- https://a.example/x", Some("a.example")),
            ("wget -q -O - https://a.example/x", Some("a.example")),
            ("wget -O b https://a.example/x", Some("a.example b")),
            ("wget -P c https://a.example/x.sh", Some("a.example c/x.sh")),
            ("invoke-restmethod https://a.example/x", Some("a.example")),
            (
                "invoke-webrequest -Uri https://a.example/x -OutFile b",
                Some("a.example b"),
            ),
            (".downloadstring \0 https://a.example/x", Some("a.example")),
            (
                ".downloadfile \0 https://a.example/x b",
                Some("a.example b"),
            ),
            (
                "start-bitstransfer -Source https://a.example/x -Destination b",
                Some("a.example b"),
            ),
            (
                "certutil -urlcache -split -f https://a.example/x b",
                Some("a.example b"),
            ),
            ("sepulkit web https://a.example/x", Some("a.example")),
            ("gh api repos/a/b", Some("github.com")),
            ("gh pr view", None),
            ("npm install a", None),
        ] {
            let words = split(line);
            let found = loaded(&words[0], &words[1..]).map(|Loaded { computer, files }| {
                let files = files.iter().map(|file| file.replace('\\', "/"));
                [vec![computer], files.collect()].concat().join(" ")
            });
            assert_eq!(found.as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn archives_and_repositories_have_a_folder() {
        for (line, expected) in [
            ("tar -xzf x.tgz", ". -"),
            ("tar xzf x.tgz -C a", "a -"),
            ("tar -czf x.tgz a", "- -"),
            ("unzip -q x.zip -d a", "a -"),
            ("7z x x.zip -oa -y", "a -"),
            ("expand-archive x.zip", "./x -"),
            ("expand-archive x.zip -DestinationPath a", "a -"),
            ("expand-archive x.zip a -Force", "a -"),
            (
                "git clone --depth 1 https://a.example/b/x.git",
                "./x a.example",
            ),
            ("git clone git@a.example:b/x a", "a a.example"),
            ("git clone ../x a", "a -"),
            ("git clone C:/x a", "a -"),
            ("git clone http://localhost:3000/x a", "a -"),
            ("gh repo clone b/x", "./x github.com"),
            ("git pull", "- -"),
        ] {
            let words = split(line);
            let folder = unpacked(&words[0], &words[1..]);
            let computer = cloned_from(&words[0], &words[1..]);
            let found = [folder, computer].map(|it| it.unwrap_or("-".into()));
            assert_eq!(found.join(" ").replace('\\', "/"), expected, "{line}");
        }
    }

    #[test]
    fn a_mark_says_where_something_is_from() {
        for number in [0, 1, 31] {
            let value = from(number);
            assert_eq!(number_of(&value), Some(number));
            assert_eq!(number_of(&format!(" {value} b")), Some(number));
            assert_eq!(number_of(&format!("a{value}")), None);
            assert_eq!(part_of(&format!("a\0b{value}c")), Some(value));
        }
        assert_eq!(number_of("\0a"), None);
        assert_eq!(part_of("\0"), None);
    }
}
