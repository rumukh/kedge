//! The files on this computer, for clients on other ones. Somebody there wants to choose a folder, to
//! see a file that an agent has written about, or to give one to an agent.
//!
//! These aren't for devices that may only watch. Everyone else can do all of this through an agent
//! anyway, except for what's in [Sepulkit's own folder](keep_out).

use std::{
    collections::BinaryHeap,
    fs, io,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use ahp_types::{
    commands::{
        DirectoryEntry, ResourceListParams, ResourceListResult, ResourceReadParams,
        ResourceReadResult, ResourceResolveParams, ResourceResolveResult, ResourceType,
    },
    errors::ahp_error_codes as ahp,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::{
    extension::{AddFile, AddedFile},
    files,
    place::CHATS,
    save,
    text::is_tricky,
};

use same_file::is_same_file;

use crate::{content, names, rpc::Fault};

/// If there are more, the first ones are enough. Nobody scrolls that far.
const MOST_ENTRIES: usize = 20_000;

/// In bytes. More has to be read in parts.
const LONGEST_FILE: u64 = 16 * 1024 * 1024;

/// Answers AHP's `resourceList`, folders first. Blocks.
pub fn list(sepulkit: &Path, params: &ResourceListParams) -> Result<ResourceListResult, Fault> {
    #[cfg(windows)]
    if params.uri == "file:///" {
        let drives = files::drives().into_iter();
        let entries = drives.map(|name| entry(name, true)).collect();
        return Ok(ResourceListResult { entries });
    }
    let path = path_of(&params.uri)?;
    let fault = |error| fault_of(&path, &error);
    if !fs::metadata(&path).map_err(fault)?.is_dir() {
        return Err(Fault::invalid(format!(
            "{} isn't a folder.",
            path.display()
        )));
    }
    keep_out(sepulkit, &files::real_path(&path).map_err(fault)?)?;
    let found = fs::read_dir(&path).map_err(fault)?.flatten();
    let entries = found.filter_map(|found| {
        // Other names can't be written as text, so nobody could ask for them.
        let name = found.file_name().into_string().ok()?;
        let is_folder = found
            .file_type()
            .is_ok_and(|kind| is_folder(kind, &found.path()));
        Some((!is_folder, name.to_lowercase(), name))
    });
    let (first, count) = first_of(entries, MOST_ENTRIES);
    if count > MOST_ENTRIES {
        tracing::warn!(path = %path.display(), count, "didn't list everything");
    }
    let entries = first.into_iter();
    let entries = entries.map(|(is_file, _, name)| entry(name, !is_file));
    Ok(ResourceListResult {
        entries: entries.collect(),
    })
}

/// Whether somebody can go on from there, also through a link.
fn is_folder(kind: fs::FileType, path: &Path) -> bool {
    // On Windows, the link itself says so. It may lead to another computer, and nobody has decided to
    // go there yet.
    #[cfg(windows)]
    let leads_to_one = {
        let _ = path;
        std::os::windows::fs::FileTypeExt::is_symlink_dir(&kind)
    };
    #[cfg(unix)]
    let leads_to_one = kind.is_symlink() && fs::metadata(path).is_ok_and(|it| it.is_dir());
    kind.is_dir() || leads_to_one
}

/// The first ones in order, and how many there are of all. It never needs more memory than for
/// these, not even with millions.
fn first_of<T: Ord>(all: impl Iterator<Item = T>, most: usize) -> (Vec<T>, usize) {
    let mut first = BinaryHeap::new();
    let mut count = 0;
    for one in all {
        count += 1;
        first.push(one);
        if first.len() > most {
            first.pop();
        }
    }
    (first.into_sorted_vec(), count)
}

fn entry(name: String, is_folder: bool) -> DirectoryEntry {
    let r#type = if is_folder { "directory" } else { "file" };
    let r#type = r#type.into();
    DirectoryEntry { name, r#type }
}

/// Answers AHP's `resourceResolve`. Blocks.
pub fn resolve(params: &ResourceResolveParams) -> Result<ResourceResolveResult, Fault> {
    let path = path_of(&params.uri)?;
    let fault = |error| fault_of(&path, &error);
    let (real, info) = if params.follow_symlinks.unwrap_or(true) {
        let real = files::real_path(&path).map_err(fault)?;
        let info = fs::metadata(&real).map_err(fault)?;
        (real, info)
    } else {
        (path.clone(), fs::symlink_metadata(&path).map_err(fault)?)
    };
    let time = |time: io::Result<SystemTime>| time.ok().map(|time| names::time(time.into()));
    Ok(ResourceResolveResult {
        uri: files::uri(&real),
        r#type: match info.file_type() {
            kind if kind.is_symlink() => ResourceType::Symlink,
            kind if kind.is_dir() => ResourceType::Directory,
            _ => ResourceType::File,
        },
        size: info
            .is_file()
            .then_some(info.len())
            .and_then(|size| i64::try_from(size).ok()),
        mtime: time(info.modified()),
        ctime: time(info.created()),
        content_type: None,
        etag: None,
    })
}

/// Answers AHP's `resourceRead` for a file. Blocks.
pub fn read(sepulkit: &Path, params: &ResourceReadParams) -> Result<ResourceReadResult, Fault> {
    let path = path_of(&params.uri)?;
    let fault = |error| fault_of(&path, &error);
    // Opening a pipe or a device could take forever, so this comes before everything else.
    let info = fs::metadata(&path).map_err(fault)?;
    if !info.is_file() {
        return Err(Fault::invalid(format!("{} isn't a file.", path.display())));
    }
    keep_out(sepulkit, &files::real_path(&path).map_err(fault)?)?;
    let range = content::Range::of(params)?;
    let (start, length) = range.within(info.len());
    if length > LONGEST_FILE {
        let limit = LONGEST_FILE / (1024 * 1024);
        return Err(Fault::invalid(format!(
            "{} is too large to be read at once. The limit is {limit} MB.",
            path.display()
        )));
    }
    let mut file = fs::File::open(&path).map_err(fault)?;
    file.seek(SeekFrom::Start(start)).map_err(fault)?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes).map_err(fault)?;
    let kind = content::image_type(&bytes).map(str::to_owned);
    Ok(content::answer(params, &bytes, info.len(), kind))
}

/// Answers [`ADD_FILE`](sepulkit_link::extension::ADD_FILE). `scratch` is the folder for the files of
/// the session. Blocks.
///
/// Whatever it has said yes to survives a power cut: the client doesn't send it again, and soon there
/// may be a prompt that names the file.
pub fn add(scratch: &Path, piece: &AddFile) -> Result<AddedFile, Fault> {
    let added = scratch.join("added");
    let folder = added.join(piece.id.to_string());
    let path = folder.join(harmless(&piece.name));
    let fault = |error| Fault::internal(format!("Can't save {}: {error}.", path.display()));
    let complete = || {
        let sepulkit = scratch.ancestors().nth(2).unwrap_or(scratch);
        save::sync_way(sepulkit, &path);
        let file = Some(files::uri(&path));
        Ok(AddedFile { file })
    };
    // The answer to the last piece may have got lost.
    if path.exists() {
        return complete();
    }
    let data = BASE64_STANDARD.decode(&piece.data);
    let data = data.map_err(|_| Fault::invalid("`data` isn't Base64."))?;
    let end = piece.position.checked_add(data.len() as u64);
    let end = end.filter(|end| *end <= piece.size);
    let end = end.ok_or_else(|| Fault::invalid("There's more of it than `size` says."))?;

    fs::create_dir_all(&added).map_err(fault)?;
    let unfinished = folder.with_extension("part");
    if !unfinished.exists() {
        clean_up(&added);
    }
    let mut options = fs::OpenOptions::new();
    let options = options.create(true).truncate(false).write(true);
    let mut file = options.open(&unfinished).map_err(fault)?;
    if file.metadata().map_err(fault)?.len() < piece.position {
        let message = "Something before this piece is missing.";
        return Err(Fault::new(ahp::CONFLICT, message));
    }
    let written = file.seek(SeekFrom::Start(piece.position));
    let written = written.and_then(|_| file.write_all(&data));
    let is_last = end == piece.size;
    // The client may have tried it before, when the file was longer.
    let written = written.and_then(|()| if is_last { file.set_len(end) } else { Ok(()) });
    written.and_then(|()| file.sync_all()).map_err(fault)?;
    drop(file);
    if !is_last {
        return Ok(AddedFile { file: None });
    }
    fs::create_dir_all(&folder).map_err(fault)?;
    save::rename(&unfinished, &path).map_err(fault)?;
    complete()
}

/// Deletes what somebody has begun to send long ago. Nobody goes on with that.
fn clean_up(added: &Path) {
    const LONG_AGO: Duration = Duration::from_secs(24 * 3600);
    for found in fs::read_dir(added).into_iter().flatten().flatten() {
        let is_old = |changed: SystemTime| changed.elapsed().is_ok_and(|age| age > LONG_AGO);
        let changed = found.metadata().and_then(|info| info.modified());
        let path = found.path();
        if path.extension().is_some_and(|it| it == "part") && changed.is_ok_and(is_old) {
            let _ = fs::remove_file(path);
        }
    }
}

/// The name of a file on another device, as the name of one here. It can't lead anywhere else, and
/// every system can open it. An agent will use it in a command, so there's nothing in it either that
/// means something to a shell between quotes, or that ends them.
fn harmless(name: &str) -> String {
    /// In characters. With four bytes each, no file system takes many more.
    const LONGEST: usize = 60;
    const TRICKY: &str =
        "/\\:*?\"<>|\n\t$`'%!;&\u{2018}\u{2019}\u{201a}\u{201b}\u{201c}\u{201d}\u{201e}\u{201f}";
    let is_fine = |c: char| !is_tricky(c) && !TRICKY.contains(c);
    let name: String = name
        .chars()
        .map(|c| if is_fine(c) { c } else { '_' })
        .collect();
    // Windows would leave out what's at the end.
    let name = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let name = name.trim_start();
    // The end says what kind of file it is.
    let count = name.chars().count();
    let name: String = name.chars().skip(count.saturating_sub(LONGEST)).collect();
    match name.is_empty() || is_device(&name) {
        true => format!("file {name}").trim_end().to_owned(),
        false => name,
    }
}

/// Whether Windows would take this for a device, wherever it is.
fn is_device(name: &str) -> bool {
    let start = name.split('.').next().unwrap_or_default();
    let start = start.trim_end().to_ascii_uppercase();
    let number = start.strip_prefix("COM").or(start.strip_prefix("LPT"));
    let is_number = |text: &str| matches!(text, "¹" | "²" | "³") || text.parse::<u8>().is_ok();
    let others = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    others.contains(&start.as_str()) || number.is_some_and(is_number)
}

/// Whoever has read Sepulkit's keys can pass for this device, also after somebody has locked them out.
/// Only the files that agents leave for their sessions are fine, and what they make in chats.
///
/// This keeps the keys from ending up on other devices by accident. It's no wall: whoever may do
/// everything can also ask an agent for them. `path` has to be real, but a folder can have several
/// real paths, for example if the computer shares it in its network. So this looks whether it's the
/// same folder, and not whether it has the same name.
fn keep_out(sepulkit: &Path, path: &Path) -> Result<(), Fault> {
    let is_sepulkit = |folder: &&Path| is_same_file(folder, sepulkit).unwrap_or(false);
    let Some(folder) = path.ancestors().find(is_sepulkit) else {
        return Ok(());
    };
    let is_open = |name: &&str| path.starts_with(folder.join(name));
    match ["scratch", CHATS].iter().any(is_open) {
        true => Ok(()),
        false => Err(Fault::new(
            ahp::PERMISSION_DENIED,
            "Sepulkit's own files are nobody else's business.",
        )),
    }
}

fn path_of(uri: &str) -> Result<PathBuf, Fault> {
    let path = files::path(uri).filter(|path| path.is_absolute());
    path.ok_or_else(|| Fault::invalid(format!("This isn't a file on this computer: {uri}")))
}

fn fault_of(path: &Path, error: &io::Error) -> Fault {
    let path = path.display();
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
            Fault::new(ahp::NOT_FOUND, format!("There's no {path}."))
        }
        io::ErrorKind::PermissionDenied => Fault::new(
            ahp::PERMISSION_DENIED,
            format!("You aren't allowed to open {path}."),
        ),
        _ => Fault::internal(format!("Can't read {path}: {error}.")),
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::{commands::ContentEncoding, common::Uri};
    use serde_json::json;

    use super::*;

    fn params<T: serde::de::DeserializeOwned>(uri: &Uri, more: serde_json::Value) -> T {
        let mut params = json!({ "channel": "ahp-root://", "uri": uri });
        for (name, value) in more.as_object().into_iter().flatten() {
            params[name] = value.clone();
        }
        serde_json::from_value(params).unwrap()
    }

    #[test]
    fn a_file_from_elsewhere_comes_in_pieces() {
        let scratch = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::now_v7();
        let add_of = |size: u64, position: usize, data: &str| {
            let piece = AddFile {
                channel: "ahp-session:/a".into(),
                id,
                name: "../../a.txt".into(),
                size,
                position: position as u64,
                data: BASE64_STANDARD.encode(data),
            };
            let added = add(scratch.path(), &piece);
            added.map(|it| it.file).map_err(|fault| fault.code)
        };
        let add = |position: usize, data: &str| add_of(6, position, data);
        assert_eq!(add(3, "def"), Err(ahp::CONFLICT));
        // The app was ended after this. When it began again, the file had become shorter.
        assert_eq!(add_of(12, 0, "123456789"), Ok(None));
        assert_eq!(add(0, "abc"), Ok(None));
        // The answer to that got lost.
        assert_eq!(add(0, "abc"), Ok(None));
        assert!(add(3, "defg").is_err());
        let file = add(3, "def").unwrap().unwrap();
        assert_eq!(add(3, "def"), Ok(Some(file.clone())));
        let path = files::path(&file).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "abcdef");
        let folder = scratch.path().join("added").join(id.to_string());
        assert_eq!(path.parent(), Some(&*folder));
        let left = fs::read_dir(scratch.path().join("added")).unwrap();
        assert_eq!(left.count(), 1, "only the folder with the file");
    }

    #[test]
    fn what_was_never_finished_doesnt_stay_for_ever() {
        let scratch = tempfile::tempdir().unwrap();
        let start = |name: &str| {
            let piece = AddFile {
                channel: "ahp-session:/a".into(),
                id: uuid::Uuid::now_v7(),
                name: name.into(),
                size: 6,
                position: 0,
                data: BASE64_STANDARD.encode("abc"),
            };
            add(scratch.path(), &piece).unwrap();
            let part = format!("added/{}.part", piece.id);
            scratch.path().join(part)
        };
        let (old, new) = (start("old"), start("new"));
        let long_ago = SystemTime::now() - Duration::from_secs(25 * 3600);
        let file = fs::OpenOptions::new().write(true).open(&old).unwrap();
        file.set_modified(long_ago).unwrap();
        drop(file);
        let last = start("last");
        assert!(!old.exists() && new.exists() && last.exists());
    }

    /// Opening one waits until somebody writes into it.
    #[cfg(unix)]
    #[test]
    fn a_pipe_holds_nobody_up() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = files::real_path(folder.path()).unwrap().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let sepulkit = folder.path().join("sepulkit");
        fs::create_dir(&sepulkit).unwrap();
        let uri = files::uri(&pipe);
        assert!(read(&sepulkit, &params(&uri, json!({}))).is_err());
        assert!(list(&sepulkit, &params(&uri, json!({}))).is_err());
    }

    #[test]
    fn no_name_from_elsewhere_does_any_harm() {
        for (name, here) in [
            ("Größe 1.tar.gz", "Größe 1.tar.gz"),
            (".env", ".env"),
            ("com.apple.log", "com.apple.log"),
            (r"C:\a\b.txt", "C__a_b.txt"),
            ("a.txt:stream", "a.txt_stream"),
            ("cod\u{202e}txt.exe", "cod_txt.exe"),
            (" a. . ", "a"),
            ("..", "file"),
            ("", "file"),
            ("nul", "file nul"),
            ("Com7.txt", "file Com7.txt"),
            ("LPT² .log", "file LPT² .log"),
            ("$(id) `id`.md", "_(id) _id_.md"),
            ("Bob’s 'a'; %PATH%", "Bob_s _a__ _PATH_"),
        ] {
            assert_eq!(harmless(name), here, "{name:?}");
        }
        let long = harmless(&format!("{}.txt", "ä".repeat(500)));
        assert_eq!((long.chars().count(), long.ends_with("ä.txt")), (60, true));
    }

    #[test]
    fn a_folder_shows_its_folders_first() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["b", "Zoo", ".hidden"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        fs::write(folder.path().join("a.txt"), "text").unwrap();
        let sepulkit = Path::new("elsewhere");
        let list = |path: &Path| list(sepulkit, &params(&files::uri(path), json!({})));
        let entries = list(folder.path()).unwrap().entries;
        let entries: Vec<_> = entries.iter().map(|it| (&*it.name, &*it.r#type)).collect();
        let expected = [
            (".hidden", "directory"),
            ("b", "directory"),
            ("Zoo", "directory"),
            ("a.txt", "file"),
        ];
        assert_eq!(entries, expected);

        let missing = list(&folder.path().join("missing")).unwrap_err();
        assert_eq!(missing.code, ahp::NOT_FOUND);
        assert!(list(&folder.path().join("a.txt")).is_err());
        let many = [5, 1, 4, 2, 3].into_iter();
        assert_eq!(first_of(many, 3), (vec![1, 2, 3], 5));
    }

    /// Somebody may want to go to another drive.
    #[cfg(windows)]
    #[test]
    fn above_everything_are_the_drives() {
        let list = |uri: String| list(Path::new("elsewhere"), &params(&uri, json!({})));
        let drives = list("file:///".into()).unwrap().entries;
        let system = std::env::var("SystemDrive").unwrap();
        assert!(drives.iter().any(|it| it.name == system), "{drives:?}");
        let inside = list(format!("file:///{system}")).unwrap().entries;
        assert!(inside.iter().any(|it| it.name == "Windows"), "{inside:?}");
    }

    #[test]
    fn a_file_can_be_read_in_parts() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("file");
        fs::write(&file, "0123456789").unwrap();
        let uri = files::uri(&file);
        let elsewhere = Path::new("elsewhere");
        let read = |more| read(elsewhere, &params(&uri, more));
        assert_eq!(read(json!({})).unwrap().data, "0123456789");
        let part = read(json!({ "position": 3, "length": 4 })).unwrap();
        assert_eq!((&*part.data, part.size), ("3456", Some(10)));
        assert_eq!(read(json!({ "position": 99 })).unwrap().data, "");
        assert!(read(json!({ "position": -1 })).is_err());

        fs::write(&file, [0xFF, 0xD8, 0xFF, 0]).unwrap();
        let image = read(json!({})).unwrap();
        assert_eq!(image.encoding, ContentEncoding::Base64);
        assert_eq!(image.content_type.as_deref(), Some("image/jpeg"));

        let resolved = resolve(&params(&uri, json!({}))).unwrap();
        assert_eq!(
            (resolved.r#type, resolved.size),
            (ResourceType::File, Some(4))
        );
        let folder = files::uri(folder.path());
        assert!(super::read(elsewhere, &params(&folder, json!({}))).is_err());
    }

    #[test]
    fn nobody_gets_the_keys() {
        let folder = tempfile::tempdir().unwrap();
        let sepulkit = files::real_path(folder.path()).unwrap().join("sepulkit");
        fs::create_dir_all(sepulkit.join("scratch/1")).unwrap();
        let read = |path: PathBuf| {
            fs::write(&path, "text").unwrap();
            let read = read(&sepulkit, &params(&files::uri(&path), json!({})));
            read.map(|it| it.data).map_err(|fault| fault.code)
        };
        let denied = Err(ahp::PERMISSION_DENIED);
        assert_eq!(read(sepulkit.join("device-key")), denied);
        assert_eq!(read(sepulkit.join("scratch/../device-key")), denied);
        assert_eq!(read(sepulkit.join("scratch/1/a")), Ok("text".into()));
        assert_eq!(
            read(sepulkit.with_file_name("sepulkit.txt")),
            Ok("text".into())
        );
        #[cfg(unix)]
        {
            let link = sepulkit.with_file_name("link");
            std::os::unix::fs::symlink(&sepulkit, &link).unwrap();
            assert_eq!(read(link.join("device-key")), denied);
        }
        #[cfg(windows)]
        {
            let other_case = sepulkit.with_file_name("SEPULKIT").join("DEVICE-KEY");
            assert_eq!(read(other_case), denied);
            // Windows shares each drive with administrators, also with those at the computer itself.
            let shared = sepulkit.to_str().unwrap().replacen(':', "$", 1);
            let shared = PathBuf::from(format!(r"\\127.0.0.1\{shared}"));
            if shared.is_dir() {
                println!("{} works", shared.display());
                assert_eq!(read(shared.join("device-key")), denied);
                assert_eq!(read(shared.join("scratch/1/a")), Ok("text".into()));
            }
        }
        let list = list(&sepulkit, &params(&files::uri(&sepulkit), json!({})));
        assert_eq!(list.unwrap_err().code, ahp::PERMISSION_DENIED);
    }

    /// Wherever it leads, nobody looks there before somebody wants to.
    #[cfg(windows)]
    #[test]
    fn a_list_doesnt_follow_its_links() {
        let folder = tempfile::tempdir().unwrap();
        let (gone, link) = (folder.path().join("gone"), folder.path().join("link"));
        fs::create_dir(&gone).unwrap();
        let mut mklink = std::process::Command::new("cmd");
        let mklink = mklink.args(["/d", "/c", "mklink", "/j"]);
        let made = mklink.args([&link, &gone]).output().unwrap();
        assert!(made.status.success());
        fs::remove_dir(&gone).unwrap();
        let folder = files::uri(folder.path());
        let list = list(Path::new("elsewhere"), &params(&folder, json!({}))).unwrap();
        let entries = list.entries.iter().map(|it| (&*it.name, &*it.r#type));
        assert_eq!(entries.collect::<Vec<_>>(), [("link", "directory")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_leads_to_its_target() {
        let folder = tempfile::tempdir().unwrap();
        let real = files::real_path(folder.path()).unwrap().join("real");
        fs::create_dir(&real).unwrap();
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let resolve = |more| resolve(&params(&files::uri(&link), more)).unwrap();
        let target = resolve(json!({}));
        assert_eq!(target.uri, files::uri(&real));
        assert_eq!(target.r#type, ResourceType::Directory);
        let itself = resolve(json!({ "followSymlinks": false }));
        assert_eq!(itself.r#type, ResourceType::Symlink);
        let folder = files::uri(folder.path());
        let entries = list(Path::new("elsewhere"), &params(&folder, json!({}))).unwrap();
        assert!(entries.entries.iter().all(|it| it.r#type == "directory"));
    }
}
