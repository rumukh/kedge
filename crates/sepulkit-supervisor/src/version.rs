//! The versions in Sepulkit's folder, side by side.
//!
//! ```text
//! bin/                              start the version that counts
//! versions/
//!   state                           says which one that is
//!   0.1.0/                          a release
//!   20261227-201500-ab12cd3/        a build from this computer
//!     version.json                  where it comes from, and what's in it
//!     sepulkit, sepulkit-host, …
//! ```
//!
//! A version never changes. It gets its name when it's complete, so a folder without `.new` is one
//! that can be used.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    fs::{self, File, FileTimes},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use jiff::Timestamp;
use semver::Version as Number;
use sepulkit_link::place;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{
    files::{remove_folder, replace, retry, sync_folder, with_suffix},
    launch,
    platform::free_space,
    state::{State, Version, now},
};

/// The folder for all of them, in Sepulkit's folder.
pub const FOLDER: &str = place::VERSIONS;

/// The folder for the programs that start the version that counts. Its path never changes.
pub const LAUNCHERS: &str = "bin";

const MANIFEST: &str = place::ABOUT_VERSION;
const NEW: &str = ".new";
const OLD: &str = ".old";

/// So much has to stay free on the disk. Without any room, no version could work.
const ROOM: u64 = 200 * 1024 * 1024;

/// So many earlier versions stay, to go back to.
const KEPT: usize = 2;

/// Nobody deletes a version that's younger than this. It may not be in the state yet, or somebody still
/// [needs it](Versions::keep).
pub const YOUNG: Duration = Duration::from_secs(60 * 60);

/// The programs of Sepulkit. A version may have more files.
pub mod program {
    use std::{
        env::consts::EXE_SUFFIX,
        path::{Path, PathBuf},
    };

    pub const CLI: &str = "sepulkit";
    pub const DESKTOP: &str = "sepulkit-desktop";
    pub const HOST: &str = "sepulkit-host";
    pub const SUPERVISOR: &str = "sepulkit-supervisor";
    /// These two are for extensions.
    pub const ENGINE: &str = "sepulkit-engine";
    pub const BUILDER: &str = "sepulkit-builder";

    pub const ALL: [&str; 6] = [CLI, DESKTOP, HOST, SUPERVISOR, ENGINE, BUILDER];

    /// No version can do without these. A server has no window, for example.
    pub const NEEDED: [&str; 3] = [CLI, HOST, SUPERVISOR];

    pub fn file_name(program: &str) -> String {
        format!("{program}{EXE_SUFFIX}")
    }

    pub fn path(folder: &Path, program: &str) -> PathBuf {
        folder.join(file_name(program))
    }
}

/// What's known about a version. It's stored, so it may only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Manifest {
    pub name: String,
    /// Such as "0.1.0". Many builds can have the same one.
    pub number: String,
    pub is_release: bool,
    /// What's new, in the words of whoever has made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Where its code is, if it was built on this computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// There were changes that aren't in the commit.
    pub has_changes: bool,
    /// In milliseconds since 1970.
    pub built: u64,
    pub added: u64,
    /// The SHA-256 of each file. The names are relative, with `/` on every system.
    pub files: BTreeMap<String, String>,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// A file for a new version.
#[derive(Clone, Debug)]
pub struct Source {
    pub path: PathBuf,
    /// Relative to the folder of the version, with `/` on every system.
    pub name: String,
}

/// All versions in Sepulkit's folder.
#[derive(Clone, Debug)]
pub struct Versions {
    folder: PathBuf,
}

impl Versions {
    pub fn of(sepulkit: &Path) -> Self {
        Self {
            folder: sepulkit.join(FOLDER),
        }
    }

    pub fn state(&self) -> PathBuf {
        self.folder.join("state")
    }

    /// Where the programs of a version are.
    pub fn folder(&self, version: &Version) -> PathBuf {
        match &version.folder {
            Some(folder) => folder.clone(),
            None => self.folder.join(&version.name),
        }
    }

    pub fn program(&self, version: &Version, program: &str) -> PathBuf {
        program::path(&self.folder(version), program)
    }

    /// The version that the programs in this folder belong to.
    pub fn at(&self, folder: &Path) -> Version {
        let name = folder.file_name().and_then(|name| name.to_str());
        let is_here = || {
            let canonical = |path: &Path| fs::canonicalize(path).ok();
            let parent = folder.parent().and_then(canonical);
            parent.is_some() && parent == canonical(&self.folder)
        };
        match name {
            Some(name) if is_here() => Version::named(name),
            _ => Version {
                name: folder.display().to_string(),
                folder: Some(folder.to_owned()),
            },
        }
    }

    /// `None` if nobody has written down anything about it, such as for a build that runs where it
    /// was built.
    pub fn manifest(&self, version: &Version) -> Option<Manifest> {
        let text = retry(|| fs::read(self.folder(version).join(MANIFEST))).ok()?;
        serde_json::from_slice(&text).ok()
    }

    /// All complete versions, the latest first.
    pub fn all(&self) -> Vec<Manifest> {
        let names = self.names().into_iter();
        let names = names.filter(|name| !name.ends_with(NEW) && !name.ends_with(OLD));
        let versions = names.filter_map(|name| {
            let manifest = self.manifest(&Version::named(&name))?;
            Some(Manifest { name, ..manifest })
        });
        let mut versions: Vec<_> = versions.collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.added));
        versions
    }

    /// Everything that Sepulkit itself has put into this folder. Somebody else may use it, too.
    pub fn own_files(&self) -> Vec<PathBuf> {
        let is_ours = |name: &String| {
            let folder = self.folder.join(name);
            // A part of it may be missing.
            let is_unfinished = name.ends_with(NEW) || name.ends_with(OLD);
            let mut programs = program::ALL.iter();
            folder.join(MANIFEST).is_file()
                || is_unfinished && programs.any(|it| program::path(&folder, it).is_file())
        };
        let folders = self.names().into_iter().filter(is_ours);
        let files = [
            "state",
            "state.new",
            "state.damaged",
            launch::STARTS,
            launch::LOCK,
        ];
        let names = folders.chain(files.map(Into::into));
        names.map(|name| self.folder.join(name)).collect()
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let folders = entries.filter(|entry| entry.file_type().is_ok_and(|it| it.is_dir()));
        let names = folders.filter_map(|folder| folder.file_name().into_string().ok());
        names.collect()
    }

    /// Copies files, and makes a version of them. It gets a name if the manifest has none. If
    /// there's one with the same content already, that's the answer. Blocks.
    pub fn add(&self, manifest: Manifest, sources: &[Source]) -> io::Result<Version> {
        if let Some(sepulkit) = self.folder.parent() {
            // Somebody may just have removed it, and it isn't a folder like any other.
            place::create(sepulkit)?;
        }
        fs::create_dir_all(&self.folder)?;
        let looks = sources.iter().map(|source| look(&source.path));
        let looks = looks.collect::<io::Result<Vec<_>>>()?;
        self.check_room(looks.iter().map(|(size, _)| size).sum())?;

        let (name, new) = self.new_folder(&manifest)?;
        let copied = copy_all(sources, &new).and_then(|files| {
            for (source, before) in sources.iter().zip(&looks) {
                if look(&source.path)? != *before {
                    let problem = format!(
                        "{} has changed while it was copied. Is something building it?",
                        source.path.display()
                    );
                    return Err(io::Error::other(problem));
                }
            }
            Ok(files)
        });
        let added = copied.and_then(|files| {
            let mut all = self.all().into_iter();
            let is_whole = |version: &Manifest| self.check(&Version::named(&version.name)).is_ok();
            if let Some(same) = all.find(|version| version.files == files && is_whole(version)) {
                remove_folder(&new)?;
                return Ok(same.name);
            }
            let manifest = Manifest {
                name: name.clone(),
                added: now(),
                files,
                ..manifest
            };
            let text = serde_json::to_vec_pretty(&manifest)?;
            replace(&new.join(MANIFEST), &text)?;
            sync_folder(&new)?;
            retry(|| fs::rename(&new, self.folder.join(&name)))?;
            sync_folder(&self.folder)?;
            Ok(name)
        });
        if added.is_err() {
            let _ = remove_folder(&new);
        }
        added.map(Version::named)
    }

    fn check_room(&self, size: u64) -> io::Result<()> {
        let free = free_space(&self.folder)?;
        if free >= size + ROOM {
            return Ok(());
        }
        let megabytes = |bytes: u64| bytes.div_ceil(1024 * 1024);
        Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "the disk doesn't have enough room. The version needs {} MB, {} MB have to stay \
                 free, and there are {} MB",
                megabytes(size),
                megabytes(ROOM),
                megabytes(free)
            ),
        ))
    }

    /// Two agents can do this at the same time.
    fn new_folder(&self, manifest: &Manifest) -> io::Result<(String, PathBuf)> {
        let base = match manifest.name.is_empty() {
            true => name_for(manifest),
            false => manifest.name.clone(),
        };
        if !is_name(&base) {
            let problem = format!("\"{base}\" can't be the name of a version");
            return Err(io::Error::new(io::ErrorKind::InvalidInput, problem));
        }
        for number in 1..100 {
            let name = match number {
                1 => base.clone(),
                _ => format!("{base}-{number}"),
            };
            let folder = self.folder.join(&name);
            let new = with_suffix(&folder, NEW);
            if folder.exists() {
                continue;
            }
            match fs::create_dir(&new) {
                Ok(()) => return Ok((name, new)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(format!(
            "there are too many versions called \"{base}\""
        )))
    }

    /// Whether everything is there and unchanged. The error is for the user. Blocks.
    pub fn check(&self, version: &Version) -> Result<(), String> {
        let folder = self.folder(version);
        for needed in program::NEEDED {
            let path = program::path(&folder, needed);
            if !path.is_file() {
                return Err(format!("There's no {}.", path.display()));
            }
        }
        if version.folder.is_some() {
            return Ok(());
        }
        let manifest = self.manifest(version);
        let manifest = manifest.ok_or_else(|| {
            let path = folder.join(MANIFEST);
            format!("Can't read {}.", path.display())
        })?;
        check_files(&folder, &manifest)
    }

    /// The most likely state if there's none, or if nobody can read it: `own` counts, and all others
    /// come before it.
    pub fn guess(&self, own: &Version) -> State {
        let others = self.all().into_iter().map(|it| Version::named(it.name));
        State {
            current: Some(own.clone()),
            since: now(),
            before: others.filter(|version| version != own).collect(),
            ..State::default()
        }
    }

    /// If the current version had been tried before, supervisors up to 0.7.0 have put the last one at the
    /// end. But that's the first to go back to. Blocks.
    pub fn repair_order(&self, state: &mut State) {
        let Some(current) = &state.current else {
            return;
        };
        let mut ended = state.ended.iter().rev();
        let came = ended.find(|outcome| outcome.to == *current && outcome.problem.is_none());
        let last = came.map(|came| &came.from);
        let about = |version: &Version| self.manifest(version).unwrap_or_default();
        let is_wrong = last.map(about).is_some_and(|last| {
            let number = Number::parse(&last.number);
            // After a way back from a later one, the end is the right place.
            number.is_ok_and(|it| it <= Number::new(0, 7, 0)) && last.added < about(current).added
        });
        let place = state
            .before
            .iter()
            .position(|version| Some(version) == last);
        if let Some(place) = place.filter(|_| is_wrong) {
            state.before[..=place].rotate_right(1);
        }
    }

    /// The earlier versions that don't have to stay. The last ones do, and so does the last
    /// release, which is the one that most people have tried.
    pub fn surplus(&self, state: &State) -> Vec<Version> {
        let is_release =
            |version: &&Version| self.manifest(version).is_some_and(|it| it.is_release);
        let mut counted = state.current.iter().chain(&state.before);
        let release = counted.find(is_release);
        let before = state.before.iter().skip(KEPT);
        before
            .filter(|version| Some(*version) != release)
            .cloned()
            .collect()
    }

    /// For as long as a version is [young](YOUNG), it stays, and this makes it young again. A command that
    /// has moved on to a later version may still look for programs in there. `programs` is the folder of
    /// the version, or one inside it. All others are none of our business. Blocks.
    pub fn keep(&self, programs: &Path) -> io::Result<()> {
        let real = |folder: &Path| match fs::canonicalize(folder) {
            // Then there's nothing left to keep.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            real => real.map(Some),
        };
        let (Some(all), Some(programs)) = (real(&self.folder)?, real(programs)?) else {
            return Ok(());
        };
        let inside = programs.strip_prefix(&all).ok();
        match inside.and_then(|inside| inside.iter().next()) {
            Some(name) => change_time(&all.join(name), SystemTime::now()),
            None => Ok(()),
        }
    }

    /// Deletes everything that none of these states mention, unless it's young or in use. Blocks.
    pub fn tidy_up<'a>(&self, states: impl IntoIterator<Item = &'a State>) {
        let mut used = HashSet::new();
        for state in states {
            let changes = state.change.iter();
            let changes = changes.flat_map(|change| [&change.from, &change.request.to]);
            let hosts = state.active.iter().chain(&state.candidate);
            // They had to go, but maybe something else was wrong. Then the user wants them back.
            let good = state.ended.iter().filter(|outcome| outcome.was_fine);
            let mentioned = (state.current.iter())
                .chain(&state.before)
                .chain(&state.supervisor)
                .chain(state.waiting.iter().map(|request| &request.to))
                .chain(hosts.map(|host| &host.version))
                .chain(good.map(|outcome| &outcome.to))
                .chain(changes);
            used.extend(mentioned.map(|version| version.name.as_str()));
        }
        for name in self.names() {
            let folder = self.folder.join(&name);
            let is_young = || {
                let changed = fs::metadata(&folder).and_then(|folder| folder.modified());
                let age = changed.map(|changed| changed.elapsed().unwrap_or_default());
                age.is_ok_and(|age| age < YOUNG)
            };
            if used.contains(name.as_str()) || (!name.ends_with(OLD) && is_young()) {
                continue;
            }
            match remove_folder(&folder) {
                Ok(true) => tracing::info!("deleted the version {name}"),
                Ok(false) => tracing::debug!("the version {name} is still in use"),
                Err(error) => tracing::warn!(%error, "can't delete the version {name}"),
            }
        }
    }
}

/// Says that a folder was changed at this time.
fn change_time(folder: &Path, time: SystemTime) -> io::Result<()> {
    let mut options = File::options();
    #[cfg(unix)]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };
        // Without this flag, Windows only opens files.
        let options = options.access_mode(FILE_WRITE_ATTRIBUTES);
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(folder)?.set_modified(time)
}

fn check_files(folder: &Path, manifest: &Manifest) -> Result<(), String> {
    for (name, expected) in &manifest.files {
        let path = folder.join(name);
        match hash(&path) {
            Ok(hash) if hash == *expected => {}
            Ok(_) => return Err(format!("{} is damaged.", path.display())),
            Err(error) => return Err(format!("Can't read {}: {error}.", path.display())),
        }
    }
    Ok(())
}

/// The release in a folder that somebody has unpacked: what's known about it, and all of its files.
/// The error is for the user. Blocks.
pub fn unpacked(folder: &Path) -> Result<(Manifest, Vec<Source>), String> {
    let manifest = fs::read(folder.join(MANIFEST)).ok();
    let manifest = manifest.and_then(|it| serde_json::from_slice::<Manifest>(&it).ok());
    let manifest = manifest.filter(|manifest| manifest.is_release);
    let manifest = manifest
        .ok_or_else(|| format!("There's no release of Sepulkit in {}.", folder.display()))?;
    let checked = check_files(folder, &manifest);
    checked.map_err(|problem| format!("{problem} Get this release once more."))?;
    let sources = manifest.files.keys().map(|name| Source {
        path: folder.join(name),
        name: name.clone(),
    });
    let sources = sources.collect();
    Ok((manifest, sources))
}

/// Sorts by time, and says which code it was.
fn name_for(manifest: &Manifest) -> String {
    let built = Timestamp::from_millisecond(manifest.built as i64).unwrap_or_default();
    let time = built.to_zoned(jiff::tz::TimeZone::system());
    let mut name = time.strftime("%Y%m%d-%H%M%S").to_string();
    if let Some(commit) = manifest
        .commit
        .as_deref()
        .and_then(|commit| commit.get(..7))
    {
        let _ = write!(name, "-{commit}");
    }
    name
}

/// Whether it can be a folder on every system, and never leads out of ours.
fn is_name(name: &str) -> bool {
    let is_fine = |character: char| character.is_ascii_alphanumeric() || "+-._".contains(character);
    !name.is_empty()
        && name.len() < 100
        && name.chars().all(is_fine)
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && ![".", NEW, OLD].iter().any(|end| name.ends_with(end))
}

fn look(path: &Path) -> io::Result<(u64, SystemTime)> {
    let look = || {
        let file = fs::metadata(path)?;
        Ok((file.len(), file.modified()?))
    };
    look().map_err(|error| about(path, &error))
}

fn about(path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn copy_all(sources: &[Source], to: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let mut folders = HashSet::new();
    for source in sources {
        if !source.name.split('/').all(is_name) || source.name == MANIFEST {
            let problem = format!("\"{}\" can't be a file of a version", source.name);
            return Err(io::Error::new(io::ErrorKind::InvalidInput, problem));
        }
        let path = to.join(&source.name);
        if let Some(folder) = path.parent().filter(|folder| *folder != to) {
            fs::create_dir_all(folder)?;
            folders.insert(folder.to_owned());
        }
        let hash = copy(&source.path, &path).map_err(|error| about(&source.path, &error))?;
        files.insert(source.name.clone(), hash);
    }
    folders.iter().try_for_each(|folder| sync_folder(folder))?;
    Ok(files)
}

/// The copy is on the disk when this returns. Returns the hash of what was copied.
pub(crate) fn copy(from: &Path, to: &Path) -> io::Result<String> {
    let mut from = retry(|| File::open(from))?;
    let mut new = File::create(to)?;
    let hash = hash_all(&mut from, &mut new)?;
    let old = from.metadata()?;
    // Whoever looks at the file later wants to know when it was built.
    new.set_times(FileTimes::new().set_modified(old.modified()?))?;
    if cfg!(unix) {
        new.set_permissions(old.permissions())?;
    }
    new.sync_all()?;
    Ok(hash)
}

/// The SHA-256 of a file, as it's in a [`Manifest`].
pub fn hash(path: &Path) -> io::Result<String> {
    hash_all(&mut retry(|| File::open(path))?, &mut io::sink())
}

fn hash_all(from: &mut File, to: &mut impl Write) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut part = vec![0; 1024 * 1024];
    loop {
        let size = match from.read(&mut part) {
            Ok(0) => break,
            Ok(size) => size,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hash.update(&part[..size]);
        to.write_all(&part[..size])?;
    }
    let hash = hash.finalize();
    Ok(hash.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Change, Request, Stage};

    struct Rig {
        folder: tempfile::TempDir,
        versions: Versions,
    }

    impl Rig {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let versions = Versions::of(&folder.path().join("sepulkit"));
            Self { folder, versions }
        }

        /// Something that was built, with this content.
        fn build(&self, content: &str) -> Vec<Source> {
            let folder = self.folder.path().join("build");
            fs::create_dir_all(folder.join("tools")).unwrap();
            let names = program::NEEDED.map(program::file_name);
            let names = names.into_iter().chain(["tools/rg".to_owned()]);
            let sources = names.map(|name| {
                let path = folder.join(&name);
                fs::write(&path, format!("{name} {content}")).unwrap();
                Source { path, name }
            });
            sources.collect()
        }

        fn add(&self, name: &str, is_release: bool) -> Version {
            let manifest = Manifest {
                name: name.into(),
                is_release,
                ..Manifest::default()
            };
            self.versions.add(manifest, &self.build(name)).unwrap()
        }

        fn names(&self) -> Vec<String> {
            let mut names = self.versions.names();
            names.sort();
            names
        }

        fn age(&self, name: &str) {
            let folder = self.versions.folder.join(name);
            change_time(&folder, SystemTime::now() - YOUNG * 2).unwrap();
        }
    }

    #[test]
    fn a_version_is_complete_or_not_there() {
        let rig = Rig::new();
        let manifest = Manifest {
            number: "0.1.0".into(),
            commit: Some("ab12cd34ef".into()),
            built: 1_800_000_000_000,
            ..Manifest::default()
        };
        let sources = rig.build("one");
        let version = rig.versions.add(manifest.clone(), &sources).unwrap();
        assert!(version.name.starts_with("2027011"), "{version:?}");
        assert!(version.name.ends_with("-ab12cd3"), "{version:?}");
        rig.versions.check(&version).unwrap();
        let read = rig.versions.manifest(&version).unwrap();
        assert_eq!(read.files.len(), 4);
        assert_eq!(read.number, "0.1.0");
        let folder = rig.versions.folder(&version);
        assert_eq!(rig.versions.at(&folder), version);
        // Sepulkit's folder is new, and no host would start in one that others can open.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sepulkit = fs::metadata(rig.folder.path().join("sepulkit")).unwrap();
            assert_eq!(sepulkit.permissions().mode() & 0o777, 0o700);
        }
        let copied = fs::metadata(folder.join("tools/rg")).unwrap();
        let built = fs::metadata(&sources[3].path).unwrap();
        assert_eq!(copied.modified().unwrap(), built.modified().unwrap());

        // The same again is no new version, and something else gets another name.
        let same = rig.versions.add(manifest.clone(), &rig.build("one"));
        assert_eq!(same.unwrap(), version);
        let other = rig.versions.add(manifest.clone(), &rig.build("two"));
        assert_eq!(other.unwrap().name, format!("{}-2", version.name));
        assert_eq!(rig.versions.all().len(), 2);

        // A missing file leaves nothing behind.
        let mut sources = rig.build("three");
        fs::remove_file(&sources[2].path).unwrap();
        let problem = rig.versions.add(manifest.clone(), &sources).unwrap_err();
        assert!(
            problem.to_string().contains("sepulkit-supervisor"),
            "{problem}"
        );
        sources[2] = Source {
            name: "../escaped".into(),
            ..sources[1].clone()
        };
        assert!(rig.versions.add(manifest, &sources).is_err());
        assert_eq!(rig.names().len(), 2);
    }

    #[test]
    fn damage_is_noticed() {
        let rig = Rig::new();
        let version = rig.add("1.0.0", true);
        let tool = rig.versions.folder(&version).join("tools/rg");
        let good = fs::read(&tool).unwrap();
        fs::write(&tool, "something else").unwrap();
        let problem = rig.versions.check(&version).unwrap_err();
        assert!(problem.contains("is damaged"), "{problem}");
        fs::write(&tool, good).unwrap();
        rig.versions.check(&version).unwrap();
        fs::remove_file(rig.versions.program(&version, program::HOST)).unwrap();
        assert!(rig.versions.check(&version).is_err());
        assert!(rig.versions.check(&Version::named("2.0.0")).is_err());
    }

    #[test]
    fn a_name_never_leads_out_of_the_folder() {
        for good in ["0.1.0", "20261227-201500-ab12cd3", "0.2.0-beta.1+x_y"] {
            assert!(is_name(good), "{good}");
        }
        for bad in [
            "", ".", "..", "../x", "a/b", r"a\b", "a.new", "a.old", "a.", "-a", "C:",
        ] {
            assert!(!is_name(bad), "{bad}");
        }
    }

    #[test]
    fn only_what_nobody_needs_is_deleted() {
        let rig = Rig::new();
        let names = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
        let versions = names.map(|name| rig.add(name, matches!(name, "1" | "3")));
        let [_, _, release, fourth, fifth, sixth, seventh, eighth, _] = &versions;
        let mut state = State {
            current: Some(seventh.clone()),
            before: vec![
                sixth.clone(),
                fifth.clone(),
                fourth.clone(),
                release.clone(),
                Version::named("gone long ago"),
            ],
            change: Some(Change {
                is_wanted: false,
                request: Request {
                    id: uuid::Uuid::nil(),
                    to: eighth.clone(),
                    at_once: false,
                    is_way_back: false,
                },
                from: seventh.clone(),
                stage: Stage::Checking,
                problem: None,
                tries: 0,
                has_worked: false,
                undoes: None,
            }),
            ..State::default()
        };
        let surplus = rig.versions.surplus(&state);
        assert_eq!(surplus, [fourth.clone(), Version::named("gone long ago")]);
        state.before.retain(|version| !surplus.contains(version));

        fs::create_dir(rig.versions.folder.join("10.new")).unwrap();
        fs::create_dir(rig.versions.folder.join("0.old")).unwrap();
        // Everything is young, so only what was about to be deleted goes.
        rig.versions.tidy_up([&state]);
        assert_eq!(rig.names().len(), names.len() + 1);
        for name in names.iter().filter(|name| **name != "9") {
            rig.age(name);
        }
        rig.versions.tidy_up([&state]);
        assert_eq!(rig.names(), ["10.new", "3", "5", "6", "7", "8", "9"]);
        rig.age("10.new");
        rig.versions.tidy_up([&state]);
        assert_eq!(rig.names(), ["3", "5", "6", "7", "8", "9"]);
    }

    /// A command that has moved on may still look for `rg` or `sepulkit` in there.
    #[test]
    fn a_version_stays_as_long_as_somebody_needs_it() {
        let rig = Rig::new();
        for name in ["1", "2", "3"] {
            rig.add(name, false);
            rig.age(name);
        }
        let folder = |name: &str| rig.versions.folder.join(name);
        for programs in [folder("1"), folder("3").join("tools")] {
            rig.versions.keep(&programs).unwrap();
        }
        // Neither of these is a version.
        for programs in [folder("4"), folder(""), folder("..")] {
            rig.versions.keep(&programs).unwrap();
        }
        rig.versions.tidy_up([]);
        assert_eq!(rig.names(), ["1", "3"]);
    }

    #[test]
    fn a_lost_state_can_be_guessed() {
        let rig = Rig::new();
        for name in ["1", "2", "3"] {
            rig.add(name, false);
            std::thread::sleep(Duration::from_millis(5));
        }
        let state = rig.versions.guess(&Version::named("2"));
        assert_eq!(state.current, Some(Version::named("2")));
        assert_eq!(state.before, [Version::named("3"), Version::named("1")]);
    }
}
