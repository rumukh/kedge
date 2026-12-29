//! Which files a program deletes or replaces.

use super::{
    SOME, UNKNOWN,
    places::Harm,
    programs::{find_option, is_option},
    rules::{drops_rows, words},
    walk::MOST_VALUES,
};

/// Whether a pattern stands for everything in a folder.
pub fn is_everything(name: &str) -> bool {
    name.contains(['*', '?', '[']) && name.chars().all(|char| "*?.[]!^{},".contains(char))
}

/// Of everything in a folder, it's one thing. What happens to it often depends on what it is.
pub fn one_of(path: &str) -> String {
    let short = path.trim_end_matches(['/', '\\']);
    let start = short.rfind(['/', '\\']).map_or(0, |slash| slash + 1);
    let (folder, name) = short.split_at(start);
    if !is_everything(name) {
        return path.into();
    }
    let folder = if folder.is_empty() { "./" } else { folder };
    format!("{folder}{SOME}")
}

/// What `New-Item` creates.
pub fn new_items(parameters: &Parameters) -> Vec<String> {
    let mut paths = parameters.paths();
    if let Some(name) = parameters.get("name") {
        if paths.is_empty() {
            paths.push(".".into());
        }
        paths = paths.iter().map(|path| within(path, name)).collect();
    }
    paths
}

/// Options with a file that a program writes, whatever was in there.
const OUTPUTS: &[(&str, &[&str])] = &[
    ("curl pandoc sort", &["-o", "--output"]),
    ("wget", &["-O", "--output-document"]),
    ("openssl", &["-out"]),
    ("pg_dump pg_dumpall", &["-f", "--file"]),
    ("mysqldump mariadb-dump", &["-r", "--result-file"]),
];

/// Returns the paths as they're given. `input` is what comes through the pipe.
pub fn harms(name: &str, arguments: &[String], input: &[String]) -> Vec<(Harm, String)> {
    use Harm::{Deletes, Links, Opens, Replaces};

    let has = |option| find_option(arguments, option).is_some();
    // Windows programs don't care about the case.
    let flag = |flag: &str| {
        let mut arguments = arguments.iter();
        arguments.position(|argument| argument.eq_ignore_ascii_case(flag))
    };
    let first = |count| arguments.iter().take(count).cloned().collect();
    let parameters = Parameters::new(arguments);
    let paths_or_input = || {
        let paths = parameters.paths();
        if paths.is_empty() {
            input.to_vec()
        } else {
            paths
        }
    };

    let (harm, paths): (Harm, Vec<String>) = match name {
        "rm" | "unlink" | "shred" | "srm" | "wipe" | "rimraf" | "del-cli" => {
            (Deletes, plain(arguments, "-n -s --iterations --size"))
        }
        "find" if has("-delete") => (Deletes, found(arguments)),
        _ if let Some(to) = synced(name, arguments) => {
            let to = Some(to).filter(|to| !is_on_server(to) || name == "rsync");
            (Deletes, all_that_isnt_new(to, arguments))
        }
        "robocopy" if flag("/mir").or(flag("/purge")).is_some() => {
            // Only its options start like this.
            let mut paths = arguments.iter().filter(|it| !it.starts_with('/'));
            (Deletes, all_that_isnt_new(paths.nth(1).cloned(), arguments))
        }
        "unzip" if has("-o") => {
            let to = value(arguments, &["-d"]);
            (Replaces, vec![within(to.as_deref().unwrap_or("."), "*")])
        }
        "tee" if !has("-a") && !has("--append") => (Replaces, plain(arguments, "")),
        "truncate" => (Replaces, plain(arguments, "-s -r --size --reference")),
        "dd" => {
            let files = arguments.iter().filter_map(|it| it.strip_prefix("of="));
            (Replaces, files.map(Into::into).collect())
        }
        "sed" | "gsed" | "perl" => (Replaces, edited_in_place(arguments)),
        "cp" | "mv" | "install" if !has("-n") && !has("--no-clobber") => {
            let to = value(arguments, &["-t", "--target-directory"]);
            let from = plain(
                arguments,
                "-t -S -m -o -g --target-directory --mode --suffix",
            );
            let is_deep = name == "cp" && ["-r", "-R", "-a", "--recursive"].into_iter().any(has);
            (Replaces, replaced_by(from, to, is_deep))
        }
        "ln" if has("-f") || has("--force") => {
            (Links, replaced_by(plain(arguments, ""), None, false))
        }
        "awk" | "gawk" if value(arguments, &["-i"]).is_some_and(|it| it == "inplace") => {
            // The first one is the program, unless that's in a file.
            let files = plain(arguments, "-i -v -F -f");
            let is_program = usize::from(!has("-f"));
            (Replaces, files.into_iter().skip(is_program).collect())
        }
        "yq" if has("-i") || has("--inplace") => {
            (Replaces, plain(arguments, "").pop().into_iter().collect())
        }
        "sponge" if !has("-a") => (Replaces, plain(arguments, "")),
        "ffmpeg" if has("-y") => (Replaces, arguments.last().cloned().into_iter().collect()),
        // Without an answer, it leaves the old one alone.
        "ssh-keygen" if !input.is_empty() => {
            (Replaces, value(arguments, &["-f"]).into_iter().collect())
        }
        "sqlite3" | "duckdb" => {
            let mut given = plain(arguments, "-cmd -separator -nullvalue -newline").into_iter();
            let file = given.next();
            let sql = given.chain(input.iter().cloned()).collect::<Vec<_>>();
            let file = file.filter(|_| drops_rows(&sql.join(" ")).is_some());
            (Replaces, file.into_iter().collect())
        }
        "tar" | "bsdtar" => return tar(arguments),
        "sdelete" | "sdelete64" => {
            let paths = arguments.iter().filter(|it| !is_option(it));
            (Deletes, paths.cloned().collect())
        }
        "chmod" | "chown" | "chgrp" if has("-R") || has("--recursive") => {
            // The first one says who may do what.
            (Opens, plain(arguments, "").into_iter().skip(1).collect())
        }
        "icacls" if flag("/t").is_some() => (Opens, first(1)),
        "takeown" if flag("/r").is_some() => {
            let file = flag("/f").and_then(|at| arguments.get(at + 1));
            (Opens, file.into_iter().cloned().collect())
        }
        "git" => return git(arguments),

        "remove-item" => {
            let mut paths = paths_or_input();
            // `rd /s /q` works in `cmd`, and there these aren't paths.
            let is_switch = |part: &str| part.len() == 1 || part.chars().nth(1) == Some(':');
            paths.retain(|path| !path.starts_with('/') || !path.split('/').skip(1).all(is_switch));
            if parameters.are_filtered() {
                let some = paths.iter().flat_map(|path| parameters.filtered(path));
                paths = some.collect();
            }
            (Deletes, paths)
        }
        ".delete" | "[io.file]::delete" | "[io.directory]::delete" => (Deletes, arguments.into()),
        // The object comes first.
        ".deletefile" | ".deletefolder" => {
            (Deletes, arguments.iter().skip(1).take(1).cloned().collect())
        }
        "[io.streamwriter]::new" if arguments.get(1).is_none_or(|appends| appends != "true") => {
            (Replaces, first(1))
        }
        "[microsoft.visualbasic.fileio.filesystem]::deletefile"
        | "[microsoft.visualbasic.fileio.filesystem]::deletedirectory"
            if flag("SendToRecycleBin").is_none() =>
        {
            (Deletes, first(1))
        }
        "clear-content" => (Replaces, paths_or_input()),
        "clear-item" => (Deletes, paths_or_input()),
        "set-content" | "out-file" | "tee-object" | "export-csv" | "export-clixml"
        | "start-transcript"
            if !parameters.has("append") && !parameters.has("noclobber") =>
        {
            (Replaces, parameters.paths().into_iter().take(1).collect())
        }
        "new-item" if parameters.has("force") => {
            let is_folder = parameters
                .get("itemtype")
                .is_some_and(|kind| ["directory", "junction"].contains(&&*kind.to_lowercase()));
            let is_link = |kind: &str| kind.eq_ignore_ascii_case("symboliclink");
            let harm = match parameters.get("itemtype").is_some_and(is_link) {
                true => Links,
                false => Replaces,
            };
            let paths = if is_folder {
                Vec::new()
            } else {
                new_items(&parameters)
            };
            (harm, paths)
        }
        "copy-item" | "move-item" => {
            let to = parameters.get("destination").map(Into::into);
            let from = if to.is_some() {
                paths_or_input()
            } else {
                parameters.paths()
            };
            (Replaces, replaced_by(from, to, parameters.has("recurse")))
        }
        "compress-archive" if parameters.has("force") => {
            let to = parameters.get("destination").map(Into::into);
            let to = to.or_else(|| parameters.paths().into_iter().nth(1));
            (Replaces, to.into_iter().collect())
        }
        "start-bitstransfer" => {
            let to = parameters.get("destination").map(Into::into);
            let to = to.or_else(|| parameters.paths().into_iter().nth(1));
            (Replaces, to.into_iter().collect())
        }
        ".downloadfile" => (
            Replaces,
            arguments.iter().skip(2).take(1).cloned().collect(),
        ),
        "expand-archive" if parameters.has("force") => {
            let to = parameters.get("destination").map(Into::into);
            let to = to.or_else(|| parameters.paths().into_iter().nth(1));
            (Replaces, vec![within(to.as_deref().unwrap_or("."), "*")])
        }
        "invoke-webrequest" | "invoke-restmethod" => {
            let to = parameters.get("outfile").map(Into::into);
            (Replaces, Vec::from_iter(to))
        }
        "[io.file]::writealltext"
        | "[io.file]::writealllines"
        | "[io.file]::writeallbytes"
        | "[io.file]::create" => (Replaces, first(1)),
        "[io.file]::copy" | "[io.file]::move" | "[io.file]::replace" if arguments.len() > 2 => {
            (Replaces, first(2).split_off(1))
        }
        _ => {
            let mut outputs = OUTPUTS.iter();
            let output = outputs.find(|(names, _)| names.split(' ').any(|it| it == name));
            let file = output.and_then(|(_, options)| value(arguments, options));
            (Replaces, file.into_iter().collect())
        }
    };
    paths.into_iter().map(|path| (harm, path)).collect()
}

/// A file that a program fills with a text that's among its arguments or comes through the pipe.
pub fn written_file(
    name: &str,
    arguments: &[String],
    input: &[String],
) -> Option<(String, Vec<String>)> {
    let parameters = Parameters::new(arguments);
    let text = |text: Option<String>| text.map_or_else(|| input.to_vec(), |text| vec![text]);
    match name {
        "tee" | "tee-object" | "out-file" => {
            let file = parameters.paths().into_iter().next()?;
            Some((file, text(None)))
        }
        "set-content" => {
            let mut paths = parameters.paths().into_iter();
            let file = paths.next()?;
            let value = parameters.get("value").map(Into::into);
            Some((file, text(value.or_else(|| paths.next()))))
        }
        "[io.file]::writealltext" => {
            let mut given = arguments.iter().cloned();
            Some((given.next()?, text(given.next())))
        }
        _ => None,
    }
}

/// The folder in which a program deletes everything that isn't in another one, if it does so. That's the
/// last one, or what comes right after something on a server.
pub fn synced(name: &str, arguments: &[String]) -> Option<String> {
    let has = |option| find_option(arguments, option).is_some();
    let words = words(name, arguments);
    let deletes = match (name, &*words) {
        ("rsync", _) => arguments.iter().any(|it| it.starts_with("--del")),
        ("aws", ["s3", "sync", ..]) => has("--delete"),
        ("gsutil", ["rsync", ..]) => has("-d"),
        ("gcloud", ["storage", "rsync", ..]) => has("--delete-unmatched-destination-objects"),
        ("azcopy", ["sync", ..]) => has("--delete-destination=true"),
        ("rclone", ["sync", ..]) => true,
        _ => false,
    };
    if !deletes {
        return None;
    }
    let mut rest = arguments.iter().skip_while(|it| !is_on_server(it));
    match (rest.next(), rest.next()) {
        (Some(_), Some(to)) if !is_option(to) => Some(to.clone()),
        (Some(server), _) => Some(server.clone()),
        (None, _) => words.last().map(ToString::to_string),
    }
}

/// `user@host:folder`, `remote:folder` or `s3://bucket`, but not `C:\folder`.
pub fn is_on_server(place: &str) -> bool {
    let has_name = |name: &str| name.len() > 1 && !name.contains(['/', '\\']);
    !is_option(place)
        && place
            .split_once(':')
            .is_some_and(|(name, _)| has_name(name))
}

/// The archive that `tar` writes, and what it takes away after that.
fn tar(arguments: &[String]) -> Vec<(Harm, String)> {
    let has = |option| find_option(arguments, option).is_some();
    let first = arguments.first().map(String::as_str).unwrap_or_default();
    // `czf` is as good as `-czf`.
    let is_short = !first.is_empty() && first.chars().all(char::is_alphabetic);
    let archive = match is_short && first.contains('f') {
        true => arguments.get(1).cloned(),
        false => value(arguments, &["-f", "--file"]),
    };
    let creates = is_short && first.contains('c') || has("-c") || has("--create");
    let mut harms = Vec::new();
    if creates {
        let file = archive.filter(|file| file != "-");
        harms.extend(file.map(|file| (Harm::Replaces, file)));
    }
    if has("--remove-files") {
        let given = plain(
            arguments,
            "-f --file -C --directory -T --files-from --exclude",
        );
        harms.extend(given.into_iter().map(|path| (Harm::Deletes, path)));
    }
    harms
}

/// What a program moves or links.
pub struct Moved {
    pub from: Vec<String>,
    pub to: String,
    pub is_link: bool,
}

/// Returns that if the program does so. `input` is what comes through the pipe.
pub fn moved(name: &str, arguments: &[String], input: &[String]) -> Option<Moved> {
    let has = |option| find_option(arguments, option).is_some();
    let parameters = Parameters::new(arguments);
    let mut is_link = false;
    let (mut from, to) = match name {
        "mv" | "ln" => {
            is_link = name == "ln";
            if is_link && !has("-s") && !has("--symbolic") {
                return None;
            }
            let to = value(arguments, &["-t", "--target-directory"]);
            let values = "-t -S -m -o -g --target-directory --mode --suffix";
            (plain(arguments, values), to)
        }
        "move-item" => {
            let from = parameters.paths();
            let from = if from.is_empty() {
                input.to_vec()
            } else {
                from
            };
            (from, parameters.get("destination").map(Into::into))
        }
        "rename-item" => {
            let mut from = parameters.paths();
            let new = parameters.get("newname").map(Into::into);
            let new = new.or_else(|| (from.len() > 1).then(|| from.pop()).flatten())?;
            let folder = from
                .first()?
                .rfind(['/', '\\'])
                .map_or("", |at| &from[0][..at]);
            let to = if folder.is_empty() {
                new
            } else {
                within(folder, &new)
            };
            (from, Some(to))
        }
        "new-item" => {
            is_link = true;
            let kind = parameters.get("itemtype")?.to_lowercase();
            if !["symboliclink", "junction"].contains(&&*kind) {
                return None;
            }
            let from = parameters.get("target").or(parameters.get("value"))?;
            (vec![from.into()], new_items(&parameters).pop())
        }
        // The new one comes first.
        "mklink" => {
            is_link = true;
            let mut paths = arguments.iter().filter(|it| !it.starts_with('/'));
            let to = paths.next().cloned();
            (paths.cloned().collect(), to)
        }
        "[io.file]::move" | "[io.directory]::move" => (
            arguments.iter().take(1).cloned().collect(),
            arguments.get(1).cloned(),
        ),
        _ => return None,
    };
    let to = match to {
        Some(to) => to,
        None if from.len() > 1 => from.pop()?,
        None => return None,
    };
    Some(Moved { from, to, is_link })
}

/// Everything in a folder that isn't in the one it's made equal to. That goes for the history of a
/// repository, too, unless it's left out.
fn all_that_isnt_new(folder: Option<String>, arguments: &[String]) -> Vec<String> {
    let Some(folder) = folder else {
        return Vec::new();
    };
    let mut all = vec![within(&folder, SOME)];
    if !arguments.iter().any(|argument| argument.contains(".git")) {
        all.push(within(&folder, ".git"));
    }
    all
}

/// What git does to a folder that isn't saved in the repository.
fn git(arguments: &[String]) -> Vec<(Harm, String)> {
    let mut folder = String::from(".");
    let mut rest = arguments;
    while let [first, others @ ..] = rest {
        if !is_option(first) {
            break;
        }
        rest = others;
        if let Some(value) = first.strip_prefix("--work-tree=") {
            folder = join(&folder, value);
        }
        if [
            "-C",
            "--work-tree",
            "-c",
            "--git-dir",
            "--namespace",
            "--exec-path",
            "--config-env",
        ]
        .contains(&&**first)
            && let [value, others @ ..] = rest
        {
            if ["-C", "--work-tree"].contains(&&**first) {
                folder = join(&folder, value);
            }
            rest = others;
        }
    }
    let has = |option| find_option(rest, option).is_some();
    let is_forced = has("-f") || has("--force");
    match *words("git", arguments) {
        ["clean", ..] if is_forced && !has("-n") => vec![(Harm::Deletes, inside(&folder))],
        ["worktree", "remove", worktree, ..] if is_forced => {
            vec![(Harm::Deletes, join(&folder, worktree))]
        }
        ["reset", ..] if has("--hard") => vec![(Harm::Resets, folder)],
        ["checkout", ..] if is_forced || rest.iter().any(|it| it == "--" || it == ".") => {
            vec![(Harm::Resets, folder)]
        }
        ["restore", ..] if !has("--staged") => vec![(Harm::Resets, folder)],
        ["rm", ..] if is_forced => vec![(Harm::Resets, folder)],
        ["switch", ..] if is_forced || has("--discard-changes") => vec![(Harm::Resets, folder)],
        // In the project, an agent may do this with its own ones.
        ["stash", "clear" | "drop", ..] => vec![(Harm::Resets, folder)],
        ["branch", ..] if has("-D") || is_forced && (has("-d") || has("--delete")) => {
            vec![(Harm::Resets, folder)]
        }
        _ => Vec::new(),
    }
}

/// The arguments that aren't options. `values` are the options that take one more argument.
pub fn plain(arguments: &[String], values: &str) -> Vec<String> {
    let mut plain = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if argument == "--" {
            plain.extend(arguments.by_ref().cloned());
        } else if values.split(' ').any(|option| option == argument) {
            arguments.next();
        } else if !is_option(argument) {
            plain.push(argument.clone());
        }
    }
    plain
}

/// The value of an option, as in `-o value`, `-ovalue`, `--option value` or `--option=value`.
pub fn value(arguments: &[String], names: &[&str]) -> Option<String> {
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        for name in names {
            let Some(rest) = argument.strip_prefix(name) else {
                continue;
            };
            if rest.is_empty() {
                return arguments.next().cloned();
            }
            if let Some(value) = rest.strip_prefix('=') {
                return Some(value.into());
            }
            if name.len() == 2 {
                return Some(rest.into());
            }
        }
        // `-sSLo value`
        let is_last = |name: &&str| name.len() == 2 && argument.ends_with(&name[1..]);
        if is_option(argument) && !argument.starts_with("--") && names.iter().any(is_last) {
            return arguments.next().cloned();
        }
    }
    None
}

/// What `find` finds: everything where it searches, or only something.
pub fn found(arguments: &[String]) -> Vec<String> {
    /// These don't care about names, times and the like.
    const ALL: &str = "-type -maxdepth -mindepth -depth -d -xdev -mount -follow -print -print0 \
         -printf -delete -exec -execdir -ok -okdir";
    let is_all = arguments
        .iter()
        .filter(|argument| is_option(argument) && !["-H", "-L", "-P"].contains(&&***argument))
        .all(|option| ALL.split_whitespace().any(|it| it == option));
    let mut ends = vec![if is_all { "*" } else { SOME }.to_owned()];
    // Something with this name may be right there.
    for at in 1..arguments.len() {
        let is_name = ["-name", "-iname"].contains(&&*arguments[at - 1]);
        let is_not = at > 1 && ["!", "-not"].contains(&&*arguments[at - 2]);
        if is_name && !is_not {
            ends.push(arguments[at].clone());
        }
    }
    let starts = arguments
        .iter()
        .skip_while(|argument| ["-H", "-L", "-P"].contains(&&***argument))
        .take_while(|argument| !is_option(argument) && *argument != "(" && *argument != "!");
    let mut starts: Vec<&str> = starts.map(String::as_str).collect();
    if starts.is_empty() {
        starts.push(".");
    }
    let starts = starts.iter();
    let all = starts.flat_map(|start| ends.iter().map(move |end| within(start, end)));
    all.take(MOST_VALUES).collect()
}

/// The files that `sed -i` or `perl -i` changes.
fn edited_in_place(arguments: &[String]) -> Vec<String> {
    let mut in_place = false;
    let mut has_script = false;
    let mut files = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if !is_option(argument) {
            files.push(argument.clone());
        } else if argument.starts_with("--") {
            in_place |= argument == "--in-place";
        } else if !argument.starts_with("-M") && !argument.starts_with("-I") {
            // `-i.bak` keeps the old one.
            in_place |= argument.ends_with('i');
            if argument.ends_with(['e', 'f']) {
                has_script = true;
                arguments.next();
            }
        }
    }
    if !in_place {
        return Vec::new();
    }
    files.into_iter().skip(usize::from(!has_script)).collect()
}

fn inside(folder: &str) -> String {
    within(folder, &UNKNOWN.to_string())
}

pub fn within(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches(['/', '\\']))
}

fn join(folder: &str, path: &str) -> String {
    let has_drive = path.chars().nth(1) == Some(':');
    let is_absolute = path.starts_with(['/', '\\', '~', UNKNOWN]) || has_drive;
    if is_absolute || folder == "." {
        path.into()
    } else {
        within(folder, path)
    }
}

/// What copying or moving something may replace. Without a destination, it's the last one. If
/// that's a folder, something in it is replaced. If there are many, it could be anything in there.
/// The same goes for a folder that's copied to where another one has its name.
fn replaced_by(mut sources: Vec<String>, to: Option<String>, is_deep: bool) -> Vec<String> {
    let to = to.or_else(|| {
        if sources.len() > 1 {
            sources.pop()
        } else {
            None
        }
    });
    let Some(to) = to else {
        return Vec::new();
    };
    let names = sources
        .iter()
        .filter_map(|source| source.rsplit(['/', '\\']).find(|name| !name.is_empty()));
    let (many, names): (Vec<&str>, Vec<&str>) =
        names.partition(|name| *name == "." || name.contains(['*', '?', '[']));
    let is_many = !many.is_empty() || names.len() > MOST_VALUES;
    let names = names.into_iter().filter(|name| !name.contains(UNKNOWN));
    let names = names.take(MOST_VALUES);
    let mut paths: Vec<String> = names.map(|name| within(&to, name)).collect();
    if is_deep {
        let inside: Vec<_> = paths.iter().map(|path| within(path, "*")).collect();
        paths.extend(inside);
    }
    paths.extend(is_many.then(|| within(&to, "*")));
    paths.push(to);
    paths
}

/// The arguments of a cmdlet.
#[derive(Default)]
pub struct Parameters<'a> {
    pub plain: Vec<&'a str>,
    /// Full names in small letters, with their values. Switches have none.
    named: Vec<(&'static str, Option<&'a str>)>,
}

/// Those that can make a difference here.
const SWITCHES: &str = "recurse force verbose debug whatif confirm append noclobber nonewline \
     notypeinformation passthru container directory file hidden raw wait nonewwindow parent leaf \
     leafbase resolve relative usebasicparsing ad af ah ar as";

/// Those that take a value. Otherwise it would look like a path.
const WITH_VALUES: &str = "path literalpath lp filepath destination destinationpath filter \
     include exclude erroraction ea errorvariable ev warningaction wa informationaction infa \
     progressaction outvariable ov outbuffer pipelinevariable variable stream credential encoding \
     value itemtype type name newname target childpath additionalchildpath depth outfile uri \
     method headers body contenttype delimiter inputobject command";

impl<'a> Parameters<'a> {
    pub fn new(arguments: &'a [String]) -> Self {
        let mut parameters = Self::default();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            if !is_option(argument) {
                parameters.plain.push(argument);
                continue;
            }
            let (name, given) = match argument[1..].split_once(':') {
                Some((name, value)) => (name, Some(value)),
                None => (&argument[1..], None),
            };
            let name = name.to_lowercase();
            // Names may be cut short.
            let find = |matches: &dyn Fn(&str) -> bool| {
                let find = |names: &'static str| names.split_whitespace().find(|it| matches(it));
                let switch = find(SWITCHES).map(|name| (name, false));
                switch.or_else(|| find(WITH_VALUES).map(|name| (name, true)))
            };
            let known = find(&|known| known == name).or_else(|| find(&|it| it.starts_with(&name)));
            let Some((name, has_value)) = known else {
                continue;
            };
            let name = match name {
                "literalpath" | "lp" | "filepath" => "path",
                "destinationpath" => "destination",
                "type" => "itemtype",
                "ov" => "outvariable",
                name => name,
            };
            let value = match given {
                None if has_value => arguments.next().map(String::as_str),
                given => given,
            };
            parameters.named.push((name, value));
        }
        parameters
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        let mut named = self.named.iter().filter(|(given, _)| *given == name);
        named.find_map(|(_, value)| *value)
    }

    /// Whether only some of the things at the paths are meant.
    pub fn are_filtered(&self) -> bool {
        let mut names = ["filter", "include"].iter();
        names.any(|name| self.get(name).is_some())
    }

    /// What's meant then.
    pub fn filtered(&self, path: &str) -> Vec<String> {
        let some = one_of(path);
        let folder = some.strip_suffix(SOME).unwrap_or(path);
        let names = ["filter", "include"]
            .iter()
            .filter_map(|name| self.get(name));
        let named = names.map(|name| within(folder, name)).collect::<Vec<_>>();
        [vec![some.clone()], named].concat()
    }

    /// Whether a switch is on.
    pub fn has(&self, name: &str) -> bool {
        let mut named = self.named.iter();
        named.any(|(given, value)| {
            *given == name && !value.is_some_and(|value| value.eq_ignore_ascii_case("false"))
        })
    }

    /// Everything that's a path, unless the cmdlet takes something else without a name.
    pub fn paths(&self) -> Vec<String> {
        let named = self.named.iter().filter(|(name, _)| *name == "path");
        named
            .filter_map(|(_, value)| *value)
            .chain(self.plain.iter().copied())
            .map(Into::into)
            .collect()
    }
}
