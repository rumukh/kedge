//! Which files a program deletes or replaces.

use std::{iter, slice};

use super::{
    SOME, UNKNOWN,
    places::Harm,
    programs::{find_option, is_option},
    rules::{drops_rows, is_about_an_image, without_values, words},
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
    use Harm::{Changes, Deletes, Links, Opens, Replaces, Takes};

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
        "rm" | "unlink" | "shred" | "srm" | "wipe" | "scrub" | "rimraf" | "del-cli" => {
            let mut paths = plain(arguments, "-n -s --iterations --size");
            // If it's a link, that's about what it leads to.
            let folders = paths.iter().filter(|path| path.ends_with('/'));
            let inside: Vec<_> = folders.map(|folder| within(folder, "*")).collect();
            paths.extend(inside);
            (Deletes, paths)
        }
        "find" if has("-delete") => (Deletes, found(arguments)),
        _ if let Some(places) = synced(name, arguments) => {
            let here = places.into_iter().filter(|to| !is_on_server(to));
            return made_equal(here.collect(), arguments, true);
        }
        "rsync" | "scp" | "xcopy" => {
            let given = match name {
                "xcopy" => folders_of(arguments),
                _ => words(name, arguments),
            };
            let keeps = ["-b", "--backup", "--ignore-existing"];
            // Then all of the path is part of the name.
            let is_relative = name == "rsync" && (has("-R") || has("--relative"));
            return copied(given, keeps.into_iter().any(has), is_relative);
        }
        // Of those that are the same, one stays.
        "fdupes" | "jdupes" if has("-d") || has("--delete") => {
            (Deletes, somewhere_in(plain(arguments, "")))
        }
        "rdfind" if value(arguments, &["-deleteduplicates"]).is_some_and(|it| it == "true") => {
            (Deletes, somewhere_in(plain(arguments, "")))
        }
        "robocopy" => {
            let to = folders_of(arguments).into_iter().skip(1);
            let deletes = flag("/mir").or(flag("/purge")).is_some();
            return made_equal(to.map(Into::into).collect(), arguments, deletes);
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
        "sed" | "perl" => {
            let edited = edited_in_place(arguments).into_iter();
            let harms = edited.flat_map(|(file, copy)| match copy {
                None => vec![(Replaces, file)],
                Some(copy) => vec![(Changes, file), (Replaces, copy)],
            });
            return harms.collect();
        }
        // What was packed goes away.
        "zip" if has("-m") || has("--move") => {
            let given = words(name, arguments).into_iter().skip(1);
            (Deletes, given.map(Into::into).collect())
        }
        "7z" if flag("-sdel").is_some() => {
            let given = words(name, arguments).into_iter().skip(2);
            (Deletes, given.map(Into::into).collect())
        }
        // Something in the archive.
        "zip" if has("-d") || has("--delete") => {
            (Replaces, plain(arguments, "").into_iter().take(1).collect())
        }
        "7z" if arguments.first().is_some_and(|it| it == "d") => (
            Replaces,
            plain(arguments, "").into_iter().skip(1).take(1).collect(),
        ),
        // It gets the name that the address ends with.
        "curl" if has("-O") || has("--remote-name") || has("--remote-name-all") => {
            let addresses = arguments.iter().filter(|it| it.contains("://"));
            let names = addresses.filter_map(|address| {
                let path = address.split(['?', '#']).next()?;
                path.rsplit('/').next().filter(|name| !name.is_empty())
            });
            (Replaces, names.map(|name| within(".", name)).collect())
        }
        "cp" | "mv" | "install" => {
            // Then it only adds something.
            let harm = match has("-n") || has("--no-clobber") {
                true => Changes,
                false => Replaces,
            };
            let to = value(arguments, &["-t", "--target-directory"]);
            let from = plain(
                arguments,
                "-t -S -m -o -g --target-directory --mode --suffix",
            );
            let is_deep = name == "cp" && ["-r", "-R", "-a", "--recursive"].into_iter().any(has);
            (harm, replaced_by(from, to, is_deep))
        }
        "ln" if has("-f") || has("--force") => {
            (Links, replaced_by(plain(arguments, ""), None, false))
        }
        "awk" if value(arguments, &["-i"]).is_some_and(|it| it == "inplace") => {
            // The first one is the program, unless that's in a file.
            let files = plain(arguments, "-i -v -F -f");
            let is_program = usize::from(!has("-f"));
            (Replaces, files.into_iter().skip(is_program).collect())
        }
        // The first one says what to change.
        "yq" if has("-i") || has("--inplace") => {
            (Replaces, plain(arguments, "").into_iter().skip(1).collect())
        }
        // The first two say what gets replaced with what.
        "sd" if !has("-p") && !has("--preview") => {
            let given = plain(arguments, "-n --max-replacements -f --flags");
            (Replaces, given.into_iter().skip(2).collect())
        }
        "sponge" if !has("-a") => (Replaces, plain(arguments, "")),
        "ffmpeg" if has("-y") => (Replaces, arguments.last().cloned().into_iter().collect()),
        "mogrify" | "magick" | "convert" => (Replaces, drawn(name, arguments)),
        // Usually it keeps the old one.
        "exiftool"
            if arguments
                .iter()
                .any(|it| it.starts_with("-overwrite_original")) =>
        {
            (Replaces, plain(arguments, ""))
        }
        _ if is_about_an_image(name, arguments) => (Replaces, plain(arguments, "")),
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
        "tar" => return tar(arguments),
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
            // They don't need spaces between them: `/s/q`.
            let is_deep = |path: &String| path.to_lowercase().split('/').any(|it| it == "s");
            let is_deep = paths
                .iter()
                .any(|path| path.starts_with('/') && is_deep(path));
            paths.retain(|path| !path.starts_with('/') || !path.split('/').skip(1).all(is_switch));
            // `del /s *.log` is about every folder in there. `rd /s x` isn't, but that's hardly a name with a dot.
            let deep = paths.iter().filter(|_| is_deep).filter_map(|path| {
                let (folder, name) =
                    path.split_at(path.rfind(['/', '\\']).map_or(0, |slash| slash + 1));
                name.contains(['*', '?', '.'])
                    .then(|| (Takes, format!("{folder}./{UNKNOWN}{name}")))
            });
            let deep: Vec<_> = deep.collect();
            if parameters.are_filtered() {
                let some = paths.iter().flat_map(|path| parameters.filtered(path));
                paths = some.collect();
            }
            let paths = paths.into_iter().map(|path| (Deletes, path));
            return paths.chain(deep).collect();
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

/// A text that a program puts into a file.
pub struct Written {
    pub file: String,
    pub text: Vec<String>,
    /// Whether what was in there stays.
    pub is_added: bool,
}

/// Returns that if the text is among the arguments or comes through the pipe.
pub fn written_file(name: &str, arguments: &[String], input: &[String]) -> Option<Written> {
    let parameters = Parameters::new(arguments);
    let is_added = match name {
        "tee" => ["-a", "--append"]
            .iter()
            .any(|it| find_option(arguments, it).is_some()),
        _ => name == "add-content" || parameters.has("append"),
    };
    let text = |text: Option<String>| text.map_or_else(|| input.to_vec(), |text| vec![text]);
    let (file, text) = match name {
        "tee" => (plain(arguments, "").into_iter().next()?, text(None)),
        "tee-object" | "out-file" => {
            let file = parameters.paths().into_iter().next()?;
            (file, text(None))
        }
        "set-content" | "add-content" => {
            let mut paths = parameters.paths().into_iter();
            let file = paths.next()?;
            let value = parameters.get("value").map(Into::into);
            (file, text(value.or_else(|| paths.next())))
        }
        "[io.file]::writealltext" => {
            let mut given = arguments.iter().cloned();
            (given.next()?, text(given.next()))
        }
        _ => return None,
    };
    Some(Written {
        file,
        text,
        is_added,
    })
}

/// Where a program deletes everything that isn't somewhere else, if it does so. That's the last place.
/// What comes right behind an option may be its value, so then it can also be the one before.
pub fn synced(name: &str, arguments: &[String]) -> Option<Vec<String>> {
    let has = |option| find_option(arguments, option).is_some();
    let (does, deletes): (&[&str], bool) = match name {
        "rsync" => (
            &[],
            arguments
                .iter()
                .any(|it| it == "--del" || it.starts_with("--delete")),
        ),
        "aws" => (&["s3", "sync"], has("--delete")),
        "gsutil" => (&["rsync"], has("-d")),
        "gcloud" => (
            &["storage", "rsync"],
            has("--delete-unmatched-destination-objects"),
        ),
        "azcopy" => (&["sync"], has("--delete-destination=true")),
        "rclone" => (&["sync"], true),
        _ => return None,
    };
    if !deletes {
        return None;
    }
    let words = words(name, arguments);
    let words = match words.starts_with(does) {
        true => &words[..],
        false => without_values(&words, arguments).filter(|words| words.starts_with(does))?,
    };
    let (_, others) = words[does.len()..].split_first()?;
    let follows_option = |word: &str| {
        let at = arguments.iter().rposition(|argument| argument == word);
        let before = at.and_then(|at| arguments.get(at.checked_sub(1)?));
        before.is_some_and(|before| is_option(before) && !before.contains('='))
    };
    let mut places = Vec::new();
    for word in others.iter().rev() {
        places.push((*word).to_owned());
        if !follows_option(word) {
            break;
        }
    }
    Some(places)
}

/// What copying these to the last one may replace here. What's in folders only counts if it's one of
/// the user's own settings, because hardly anybody could say what else is in there.
fn copied(mut given: Vec<&str>, keeps: bool, is_relative: bool) -> Vec<(Harm, String)> {
    let Some(to) = given
        .pop()
        .filter(|to| !given.is_empty() && !is_on_server(to))
    else {
        return Vec::new();
    };
    // `me@host:a.txt`
    let names = given.iter().filter_map(|from| match is_relative {
        true => from.rsplit(':').next(),
        false => from.rsplit(['/', '\\', ':']).next(),
    });
    let names = names.filter(|name| !name.is_empty() && !name.contains(['*', '?', '[', UNKNOWN]));
    let files = names.take(MOST_VALUES).map(|name| within(to, name));
    let files = files.chain([to.to_owned()]).collect::<Vec<_>>();
    let inside = files.iter().map(|file| (Harm::Changes, within(file, "*")));
    let inside = inside.collect::<Vec<_>>();
    let harm = match keeps {
        true => Harm::Changes,
        false => Harm::Replaces,
    };
    let files = files.into_iter().map(|file| (harm, file));
    files.chain(inside).collect()
}

/// The pictures that ImageMagick replaces: the last one, or all of them.
fn drawn(name: &str, arguments: &[String]) -> Vec<String> {
    let has = |option| find_option(arguments, option).is_some();
    let does = arguments.first().map(String::as_str).unwrap_or_default();
    if name == "mogrify" || name == "magick" && does == "mogrify" {
        // Then the new ones are somewhere else.
        let is_elsewhere = has("-path") || has("-format");
        return match is_elsewhere {
            true => Vec::new(),
            false => plain(arguments, ""),
        };
    }
    let last = arguments.last().filter(|_| does != "identify");
    last.into_iter().cloned().collect()
}

/// Files in these folders, or in one below.
fn somewhere_in(folders: Vec<String>) -> Vec<String> {
    let folders = folders.iter().map(|folder| within(folder, SOME));
    folders.collect()
}

/// The two places that `robocopy` or `xcopy` gets. An option such as `/R:3` has no other slash in front
/// of its value.
pub fn folders_of(arguments: &[String]) -> Vec<&str> {
    let is_option = |argument: &str| {
        let option = argument.strip_prefix('/');
        let name = option.and_then(|option| option.split(':').next());
        name.is_some_and(|name| !name.contains(['/', '\\']))
    };
    let folders = arguments.iter().map(String::as_str);
    folders
        .filter(|argument| !is_option(argument))
        .take(2)
        .collect()
}

/// Whether `robocopy` takes everything away from where it was.
pub fn moves(arguments: &[String]) -> bool {
    let is_it = |it: &String| ["/mov", "/move"].contains(&&*it.to_lowercase());
    arguments.iter().any(is_it)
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
    /// Whether it has that name from now on, also if there's a folder.
    pub is_itself: bool,
    /// Whether it comes through the pipe. Then it can be from several folders.
    pub is_piped: bool,
}

/// Returns that if the program does so. `input` is what comes through the pipe.
pub fn moved(name: &str, arguments: &[String], input: &[String]) -> Vec<Moved> {
    if ["sed", "perl"].contains(&name) {
        // What was in the file is only in the copy then.
        let edited = edited_in_place(arguments).into_iter();
        let moved = edited.filter_map(|(file, copy)| {
            Some(Moved {
                from: vec![file],
                to: copy?,
                is_link: false,
                is_itself: true,
                is_piped: false,
            })
        });
        return moved.collect();
    }
    one_moved(name, arguments, input).into_iter().collect()
}

/// The same for a program that only makes a copy.
pub fn duplicated(name: &str, arguments: &[String]) -> Option<Moved> {
    let mut is_itself = false;
    let (mut from, to) = match name {
        "[io.file]::copy" => (
            arguments.iter().take(1).cloned().collect(),
            arguments.get(1).cloned(),
        ),
        "rsync" => (
            plain(arguments, "-e -f --rsh --filter --exclude --include"),
            None,
        ),
        "robocopy" => {
            is_itself = true;
            let mut paths = folders_of(arguments).into_iter().map(Into::into);
            (paths.next().into_iter().collect(), paths.next())
        }
        "cp" | "install" | "ln" => {
            let values = "-t -S -m -o -g --target-directory --mode --suffix";
            let to = value(arguments, &["-t", "--target-directory"]);
            (plain(arguments, values), to)
        }
        "copy-item" => {
            let parameters = Parameters::new(arguments);
            let to = parameters.get("destination").map(Into::into);
            (parameters.paths(), to)
        }
        // `x.gz` is `x` then.
        "gzip" | "gunzip" | "xz" | "unxz" | "bzip2" | "bunzip2" | "zstd" | "unzstd" => {
            let has = |option| find_option(arguments, option).is_some();
            let is_back = name.contains("un") || has("-d") || has("--decompress");
            if !is_back || has("-c") || has("--stdout") {
                return None;
            }
            let mut from = plain(arguments, "-o -S -T");
            from.truncate(1);
            is_itself = true;
            let own = from.first()?.rsplit_once('.').map(|(name, _)| name.into());
            (from, value(arguments, &["-o"]).or(own))
        }
        _ => return None,
    };
    let to = to.or_else(|| (from.len() > 1).then(|| from.pop()).flatten())?;
    Some(Moved {
        from,
        to,
        is_link: false,
        is_itself,
        is_piped: false,
    })
}

fn one_moved(name: &str, arguments: &[String], input: &[String]) -> Option<Moved> {
    let has = |option| find_option(arguments, option).is_some();
    let parameters = Parameters::new(arguments);
    let mut is_link = false;
    let mut is_itself = false;
    let mut is_piped = false;
    let (mut from, to) = match name {
        "mv" | "ln" => {
            is_link = name == "ln";
            if is_link && !has("-s") && !has("--symbolic") {
                return None;
            }
            is_itself = has("-T")
                || has("--no-target-directory")
                || is_link && (has("-n") || has("-h") || has("--no-dereference"));
            let to = value(arguments, &["-t", "--target-directory"]);
            let values = "-t -S -m -o -g --target-directory --mode --suffix";
            (plain(arguments, values), to)
        }
        "move-item" => {
            let mut from = parameters.paths();
            is_piped = from.is_empty();
            if is_piped {
                from = input.to_vec();
            }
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
        // What was in one folder is in the other one then.
        "robocopy" => {
            if !moves(arguments) {
                return None;
            }
            is_itself = true;
            let mut paths = folders_of(arguments).into_iter().map(Into::into);
            (paths.next().into_iter().collect(), paths.next())
        }
        _ => return None,
    };
    let to = match to {
        Some(to) => to,
        None if from.len() > 1 => from.pop()?,
        None => return None,
    };
    Some(Moved {
        from,
        to,
        is_link,
        is_itself,
        is_piped,
    })
}

/// What happens to folders that are made equal to another one. Some programs write right into a file that's
/// in both.
fn made_equal(folders: Vec<String>, arguments: &[String], deletes: bool) -> Vec<(Harm, String)> {
    let inside = folders.iter().map(|to| (Harm::Changes, within(to, "*")));
    let mut harms: Vec<_> = inside.collect();
    if deletes {
        let gone = all_that_isnt_new(folders, arguments).into_iter();
        harms.extend(gone.map(|path| (Harm::Deletes, path)));
    }
    harms
}

/// Everything in folders that isn't in the one they're made equal to. That goes for the history of a
/// repository, too, unless it's left out.
fn all_that_isnt_new(folders: Vec<String>, arguments: &[String]) -> Vec<String> {
    // `--exclude=.git/`, but not `--exclude-from=.gitignore`
    let is_history = |argument: &String| {
        let mut parts = argument.split(['/', '\\', '=', ' ', ',']);
        parts.any(|part| [".git", ".git*", ".*"].contains(&part))
    };
    let leaves_history = arguments.iter().any(is_history);
    let folders = folders.iter().flat_map(|folder| {
        let history = (!leaves_history).then(|| within(folder, ".git"));
        [Some(within(folder, SOME)), history].into_iter().flatten()
    });
    folders.collect()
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
    let is_new = has("-b") || has("-B");
    match *words("git", arguments) {
        ["clean", ..] if is_forced && !has("-n") => vec![(Harm::Cleans, inside(&folder))],
        ["worktree", "remove", worktree, ..] => {
            let harm = if is_forced {
                Harm::Deletes
            } else {
                Harm::Takes
            };
            vec![(harm, join(&folder, worktree))]
        }
        ["reset", ..] if has("--hard") => vec![(Harm::Resets, folder)],
        ["checkout", ..]
            if is_forced || rest.iter().any(|it| ["--", ".", "./"].contains(&&**it)) =>
        {
            vec![(Harm::Resets, folder)]
        }
        ["restore", ..] if !has("--staged") => vec![(Harm::Resets, folder)],
        ["restore", ..] if has("--worktree") => vec![(Harm::Touches, folder)],
        ["rm", ..] if is_forced => vec![(Harm::Resets, folder)],
        ["switch", ..] if is_forced || has("--discard-changes") => vec![(Harm::Resets, folder)],
        // In the project, an agent may do this with its own ones.
        ["stash", "clear" | "drop", ..] => vec![(Harm::Forgets, folder)],
        ["branch", ..] if has("-D") || is_forced && (has("-d") || has("--delete")) => {
            vec![(Harm::Forgets, folder)]
        }
        _ if has("--abort") || has("--skip") => vec![(Harm::Touches, folder)],
        // A new branch that starts right here has the same files. What comes behind `-c` isn't a word.
        ["checkout", _] if is_new => Vec::new(),
        ["switch"] => Vec::new(),
        // Any of these words can be a file: `git checkout a.txt` asks as little as `git checkout main`. But no
        // branch is called `*.txt`, and git looks for that everywhere.
        ["checkout", ref words @ ..] if !is_new => {
            let is_pattern =
                |word: &&str| word.starts_with(':') || word.contains(['*', '?', '[', UNKNOWN]);
            if words.iter().any(is_pattern) {
                return vec![(Harm::Touches, folder)];
            }
            let files = words.iter().map(|word| (Harm::Takes, join(&folder, word)));
            files.chain([(Harm::Switches, folder.clone())]).collect()
        }
        ["checkout" | "switch" | "merge" | "pull" | "rebase", ..] => {
            vec![(Harm::Switches, folder)]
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
    next_value(&mut arguments, names)
}

/// The same if it's there several times.
pub fn values(arguments: &[String], names: &[&str]) -> Vec<String> {
    let mut arguments = arguments.iter();
    iter::from_fn(|| next_value(&mut arguments, names)).collect()
}

fn next_value(arguments: &mut slice::Iter<String>, names: &[&str]) -> Option<String> {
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
    if arguments
        .iter()
        .any(|it| ["-L", "-follow"].contains(&&**it))
    {
        // Links can lead anywhere.
        starts.push("\0");
    }
    let starts = starts.iter();
    let all = starts.flat_map(|start| ends.iter().map(move |end| within(start, end)));
    all.take(MOST_VALUES).collect()
}

/// The files that `sed -i` or `perl -i` changes, and where a copy of each one goes, as with `-i.bak`.
fn edited_in_place(arguments: &[String]) -> Vec<(String, Option<String>)> {
    let mut end = None;
    let mut has_script = false;
    let mut files = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if !is_option(argument) {
            files.push(argument.clone());
        } else if let Some(option) = argument.strip_prefix("--") {
            if let Some(given) = option.strip_prefix("in-place") {
                end = Some(given.trim_start_matches('=').to_owned());
            }
            has_script |= option.starts_with("expression") || option.starts_with("file");
            if ["expression", "file"].contains(&option) {
                arguments.next();
            }
        } else if let Some(at) = argument.find(['i', 'e', 'f', 'M', 'I', 'F']) {
            // What comes behind one of these belongs to it: `-i.bak`, `-es/a/b/`
            let given = &argument[at + 1..];
            match argument.as_bytes()[at] {
                b'i' => end = Some(given.to_owned()),
                b'e' | b'f' => {
                    has_script = true;
                    if given.is_empty() {
                        arguments.next();
                    }
                }
                _ => {}
            }
        }
    }
    let Some(end) = end else {
        return Vec::new();
    };
    let files = files.into_iter().skip(usize::from(!has_script));
    let with_copy = files.map(|file| {
        let copy = (!end.is_empty()).then(|| format!("{file}{end}"));
        (file, copy)
    });
    with_copy.collect()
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
     method headers body contenttype delimiter inputobject command proxy proxycredential infile \
     timeoutsec useragent websession sessionvariable certificate certificatethumbprint \
     authentication token form maximumredirection maximumretrycount retryintervalsec \
     transferencoding custommethod";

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
        let named = self.named.iter();
        let named = named.filter(|(name, _)| ["filter", "include"].contains(name));
        let named = named.filter_map(|(_, name)| Some(within(folder, (*name)?)));
        iter::once(some.clone()).chain(named).collect()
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
