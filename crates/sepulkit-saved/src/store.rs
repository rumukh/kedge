//! Keeps files for a while, and gives them back.
//!
//! Each command has a folder, with a second name for every file that it takes away, and a list that says
//! where they belong. That takes no time and no space: what a program deletes is only one of its names. If
//! a program can write into the file, that would change it under both names, so then it's a copy.
//!
//! Second names only work on the same drive. So other drives have such a folder at their top, as the recycle
//! bin does it.

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    hash::{BuildHasher, DefaultHasher, Hasher, RandomState},
    io::{self, Read},
    iter,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use sepulkit_link::place;
use sepulkit_paths as paths;
use serde::{Deserialize, Serialize};

use crate::{
    File, Found,
    system::{self, Drives, RealDrives},
};

/// After that, everything goes.
pub const LONGEST: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The most that's kept of one command. Whoever deletes more may need the space.
const MOST_FILES: usize = 5_000;
const LARGEST: u64 = 1 << 30;
/// The same for all commands on one drive.
const LARGEST_OF_ALL: u64 = 10 << 30;
/// Of what's still free on a drive, one command only gets this part.
const SHARE: u64 = 10;
/// If less than this is free, and less than a tenth of the drive, the oldest ones go.
const LEAST_FREE: u64 = 10 << 30;

/// Copies take space and time. What's only named in a command mostly stays as it is.
const MOST_COPIED: u64 = 100 << 20;
const LARGEST_GUESS: u64 = 10 << 20;

/// At the top of another drive.
const TOP: &str = ".sepulkit-saved";
const LIST: &str = "saved.json";
const NEW_LIST: &str = "saved.new";

/// Somebody may still be at it. After that, they've never come to an end.
const UNFINISHED: Duration = Duration::from_secs(60 * 60);

const ON_ANOTHER_DRIVE: &str = "on a drive where nothing can be saved";

pub struct Store {
    own: PathBuf,
    drives: Arc<dyn Drives>,
    /// About how much there is in each folder.
    sizes: Mutex<HashMap<PathBuf, u64>>,
    /// Several commands can be about the same file. So nobody else gives it a name or takes one away between
    /// counting its names and doing that.
    names: Mutex<()>,
}

/// What a command was, for whoever looks for something later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct About {
    /// Of the call. No other one has the same.
    pub id: String,
    #[serde(default)]
    pub session: String,
    pub command: String,
    /// Where it has run.
    pub folder: PathBuf,
    /// When, in milliseconds since 1970.
    pub at: u64,
}

/// What's kept of a command on one drive.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct List {
    #[serde(flatten)]
    about: About,
    /// The folder of the Sepulkit that keeps it. Several can use the same drive.
    owner: PathBuf,
    /// Before that, it isn't certain what the command takes away.
    is_over: bool,
    files: Vec<Kept>,
    /// Those that had nothing in them.
    #[serde(default)]
    folders: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub path: PathBuf,
    /// Where it is now.
    pub place: PathBuf,
    pub size: u64,
    modified: Option<u64>,
    /// How many names it had before it got this one.
    #[serde(default)]
    names: u64,
    /// Of its content, if it's a copy.
    #[serde(default)]
    hash: Option<u64>,
    /// A second name of the file itself, next to a copy that's only a guess. It says whether the file has only
    /// moved.
    #[serde(default)]
    link: Option<PathBuf>,
    is_copy: bool,
    /// Whether the command could write into it, although it's too large for a copy.
    #[serde(default)]
    is_unsafe: bool,
}

#[derive(Clone, Debug)]
struct Part {
    folder: PathBuf,
    list: List,
    /// How many more files, bytes and copied bytes there's room for.
    left: (usize, u64, u64),
}

/// Something that isn't kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotSaved {
    pub path: PathBuf,
    pub why: String,
}

/// What was kept before a command, see [`Store::settle`]. If this is dropped, [`Store::clean`] takes care of
/// it.
#[derive(Debug)]
pub struct Pending {
    about: About,
    parts: Vec<Part>,
    missed: Vec<Missed>,
    /// Where nobody knows what's lost.
    unseen: Vec<NotSaved>,
}

#[derive(Debug)]
struct Missed {
    what: NotSaved,
    /// The size of a file, and when it has changed. That says whether it's really gone then.
    before: Option<(u64, Option<u64>)>,
}

/// What a command has really taken away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    pub id: String,
    /// These had something in them that can come back.
    pub saved: Vec<PathBuf>,
    pub not_saved: Vec<NotSaved>,
}

/// Everything that's kept of a command.
#[derive(Clone, Debug)]
pub struct Entry {
    pub about: About,
    parts: Vec<Part>,
}

/// What has become of a file that somebody wants back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Back {
    Restored,
    /// Something else was at its place, and that's kept now.
    Exchanged,
    /// It's still there, or somebody else has brought it back.
    IsThere,
    Failed(String),
}

impl About {
    /// For something that comes now.
    pub fn new(id: String, session: String, command: String, folder: &Path) -> Self {
        Self {
            id,
            session,
            command,
            folder: folder.into(),
            at: millis(SystemTime::now()).unwrap_or_default(),
        }
    }
}

impl Store {
    pub fn new(own: PathBuf) -> Self {
        Self::with_drives(own, Arc::new(RealDrives))
    }

    pub fn with_drives(own: PathBuf, drives: Arc<dyn Drives>) -> Self {
        Self {
            own,
            drives,
            sizes: Mutex::default(),
            names: Mutex::default(),
        }
    }

    /// Keeps files before a command takes them away, the first ones first. Those that are gone already don't
    /// matter.
    pub fn keep(&self, about: About, found: Found) -> Pending {
        let mut pending = Pending {
            about,
            parts: Vec::new(),
            missed: Vec::new(),
            unseen: found.unseen,
        };
        let mut drives = HashMap::new();
        let is_over = || found.guesses_end.is_some_and(|end| Instant::now() > end);
        for file in found.files {
            match self.keep_one(&mut pending, &mut drives, &file, !is_over()) {
                Err(error) if error.kind() != io::ErrorKind::NotFound && !file.only_moves => {
                    let why = error.to_string();
                    pending.missed.push(Missed::file(&file, why));
                }
                _ => {}
            }
        }
        if let Some(first) = pending.parts.first_mut() {
            first.list.folders = found.folders;
        }
        pending.missed.extend(
            found
                .others
                .into_iter()
                .map(|what| Missed { what, before: None }),
        );
        // Without its list, nobody would find anything of it again.
        for part in &mut pending.parts {
            if let Err(error) = part.write() {
                part.delete();
                pending
                    .missed
                    .extend(part.list.files.drain(..).map(|kept| Missed {
                        before: Some((kept.size, kept.modified)),
                        what: NotSaved {
                            path: kept.path,
                            why: error.to_string(),
                        },
                    }));
            }
        }
        pending
    }

    fn keep_one(
        &self,
        pending: &mut Pending,
        drives: &mut HashMap<u64, Result<usize, String>>,
        file: &File,
        has_time: bool,
    ) -> io::Result<()> {
        let drive = self.drives.number(&file.path)?;
        let part = drives.entry(drive).or_insert_with(|| {
            let part = self.begin(&file.path, drive, &pending.about);
            pending.parts.push(part.map_err(|error| error.to_string())?);
            Ok(pending.parts.len() - 1)
        });
        let part = part.clone().map_err(io::Error::other)?;
        let part = &mut pending.parts[part];
        if file.path.to_str().is_none() {
            return Err(io::Error::other("its name isn't UTF-8"));
        }
        if !file.is_here {
            return Err(io::Error::other("only in the cloud"));
        }
        let (files, bytes, copied) = part.left;
        if files == 0 || file.size > bytes {
            let why = match files {
                0 => format!("more than {MOST_FILES} files"),
                _ => "too much to save".into(),
            };
            return Err(io::Error::other(why));
        }
        let place = part.place_of(&file.path);
        let number = part.list.files.len();
        let link = part.folder.join(format!("{number}-moved"));
        let most = if file.is_guess { LARGEST_GUESS } else { copied };
        let alone = self.names.lock();
        let names = system::look(&file.path)?.names;
        let gets_copy = file.needs_copy || file.may_need_copy && has_time;
        let is_copy = gets_copy && file.size <= most.min(copied)
            || fs::hard_link(&file.path, &place).is_err();
        let has_link = is_copy && !file.needs_copy && fs::hard_link(&file.path, &link).is_ok();
        drop(alone);
        let mut hash = None;
        if is_copy {
            let copied = match file.size > copied {
                true => Err(io::Error::other("too large for a copy")),
                false => {
                    hash = hash_of(&file.path, file.size);
                    copy(&file.path, &place, file.modified)
                }
            };
            copied.inspect_err(|_| drop(fs::remove_file(&link)))?;
            part.left.2 -= file.size;
        }
        part.left = (files - 1, bytes - file.size, part.left.2);
        part.list.files.push(Kept {
            path: file.path.clone(),
            place,
            size: file.size,
            modified: file.modified.and_then(millis),
            names,
            hash,
            link: has_link.then_some(link),
            is_copy,
            is_unsafe: (file.needs_copy || file.may_need_copy) && !is_copy,
        });
        Ok(())
    }

    /// Makes a folder for what this command takes away on a drive.
    fn begin(&self, path: &Path, drive: u64, about: &About) -> io::Result<Part> {
        place::create(&self.own)?;
        let above = match self.drives.number(&self.own)? == drive {
            true => self.own.clone(),
            false => {
                let top = self.drives.top(path);
                make_top(&top.ok_or_else(|| io::Error::other(ON_ANOTHER_DRIVE))?)?
            }
        };
        let (free, _) = self.drives.space(&above)?;
        let room = LARGEST_OF_ALL.saturating_sub(self.size_of(&above));
        let folder = above.join(&about.id);
        fs::create_dir(&folder)?;
        Ok(Part {
            folder,
            list: List {
                about: about.clone(),
                owner: self.own.clone(),
                is_over: false,
                files: Vec::new(),
                folders: Vec::new(),
            },
            left: (MOST_FILES, LARGEST.min(free / SHARE).min(room), MOST_COPIED),
        })
    }

    /// Keeps what was in a file, as somebody has read it who replaces it now. If nothing comes of that, somebody has to
    /// [delete](Self::delete) this again.
    pub fn keep_content(&self, about: About, path: &Path, content: &[u8]) -> io::Result<Entry> {
        let now = fs::metadata(path)?;
        let mut part = self.begin(path, self.drives.number(path)?, &about)?;
        let size = content.len() as u64;
        let mut keep = || {
            let (_, bytes, copied) = part.left;
            if size > bytes.min(copied) {
                return Err(io::Error::other("too much to save"));
            }
            let place = part.place_of(path);
            fs::write(&place, content)?;
            fs::set_permissions(&place, now.permissions())?;
            let mut hasher = DefaultHasher::new();
            hasher.write(content);
            part.list.files.push(Kept {
                path: path.into(),
                place,
                size,
                modified: now.modified().ok().and_then(millis),
                names: 1,
                hash: Some(hasher.finish()),
                link: None,
                is_copy: true,
                is_unsafe: false,
            });
            part.list.is_over = true;
            part.write()
        };
        if let Err(error) = keep() {
            self.delete_part(&part);
            return Err(error);
        }
        self.add_size(&part);
        Ok(Entry {
            about,
            parts: vec![part],
        })
    }

    /// Takes a file away, and keeps it. Whatever is there at that moment goes in one step, and only then, `is_right`
    /// looks at it. So nobody can have written something in between that gets lost. If it isn't the right one, it goes
    /// back to its place, and this returns `None`.
    pub fn take(
        &self,
        about: About,
        path: &Path,
        is_right: impl FnOnce(&[u8]) -> bool,
    ) -> io::Result<Option<Entry>> {
        // Otherwise, a program of a stranger could turn it into a link, and then it's about somebody else's file.
        #[cfg(windows)]
        let _held = {
            let above = path.parent().ok_or(io::ErrorKind::NotFound)?;
            patiently(|| paths::held::hold(above))?
        };
        let now = fs::symlink_metadata(path)?;
        if !now.is_file() {
            return Err(io::Error::other("this isn't an ordinary file"));
        }
        let mut part = self.begin(path, self.drives.number(path)?, &about)?;
        let place = part.place_of(path);
        part.list.files.push(Kept {
            path: path.into(),
            place: place.clone(),
            size: now.len(),
            modified: now.modified().ok().and_then(millis),
            names: system::look(path).map_or(1, |it| it.names),
            hash: None,
            link: None,
            is_copy: false,
            is_unsafe: false,
        });
        // Before it goes, or nobody would find it if the computer stops right now.
        let taken = part
            .write()
            .and_then(|()| patiently(|| fs::rename(path, &place)));
        if let Err(error) = taken {
            self.delete_part(&part);
            return Err(error);
        }
        let is_right = fs::read(&place).is_ok_and(|content| is_right(&content));
        if !is_right {
            // Without a second name, somebody could lose what they have put there by now.
            let has_gone_back = match patiently(|| fs::hard_link(&place, path)) {
                Err(_) if fs::symlink_metadata(path).is_err() => fs::rename(&place, path),
                linked => linked,
            };
            if has_gone_back.is_ok() {
                self.delete_part(&part);
                return Ok(None);
            }
        }
        part.list.is_over = true;
        // If this fails, somebody else brings it to an end later.
        let _ = part.write();
        self.add_size(&part);
        Ok(is_right.then(|| Entry {
            about,
            parts: vec![part],
        }))
    }

    /// Everything that's kept of one file, the latest first.
    pub fn versions(&self, path: &Path) -> Vec<Kept> {
        let all = self.list().into_iter().flat_map(|entry| entry.parts);
        let all = all.flat_map(|part| part.list.files);
        all.filter(|kept| kept.path == path).collect()
    }

    fn add_size(&self, part: &Part) {
        let above = part.folder.parent().unwrap_or(&part.folder);
        let mut sizes = self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        let size = sizes.get_mut(above);
        size.into_iter().for_each(|size| *size += part.size());
    }

    /// Once a command is over. What's still at its place loses its second name, or that would change together
    /// with the file.
    pub fn settle(&self, pending: Pending) -> Settled {
        let mut settled = Settled {
            id: pending.about.id,
            ..Settled::default()
        };
        for mut part in pending.parts {
            self.finish(&mut part, &mut settled.not_saved);
            let saved = part.list.files.iter().map(|kept| kept.path.clone());
            settled.saved.extend(saved);
            self.add_size(&part);
        }
        let missed = pending.missed.into_iter().filter(Missed::is_gone);
        settled.not_saved.extend(missed.map(|it| it.what));
        settled.not_saved.extend(pending.unseen);
        settled
    }

    fn finish(&self, part: &mut Part, not_saved: &mut Vec<NotSaved>) {
        part.list.is_over = true;
        part.list.files.retain_mut(|kept| {
            let alone = self.names.lock();
            let state = kept.state();
            let place = (state != State::Lost).then(|| kept.place.clone());
            for path in kept.link.take().into_iter().chain(place) {
                let _ = patiently(|| fs::remove_file(&path));
            }
            drop(alone);
            if let State::Changed(why) = state {
                not_saved.push(NotSaved {
                    path: kept.path.clone(),
                    why: why.into(),
                });
            }
            state == State::Lost
        });
        let is_gone = |folder: &PathBuf| fs::symlink_metadata(folder).is_err();
        part.list.folders.retain(is_gone);
        self.put_down(part);
    }

    /// Writes down what's left of it.
    fn put_down(&self, part: &Part) {
        if part.list.files.is_empty() || part.write().is_err() {
            self.delete_part(part);
        }
    }

    fn delete_part(&self, part: &Part) {
        part.delete();
        // At the top of a drive, nothing of it stays.
        let above = part.folder.parent().filter(|above| *above != self.own);
        let _ = above.map(fs::remove_dir);
    }

    /// Everything that's kept, the latest first.
    pub fn list(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = Vec::new();
        for part in self.folders().iter().flat_map(|above| self.parts_in(above)) {
            let known = entries
                .iter_mut()
                .find(|it| it.about.id == part.list.about.id);
            match known {
                Some(entry) => entry.parts.push(part),
                None => entries.push(Entry {
                    about: part.list.about.clone(),
                    parts: vec![part],
                }),
            }
        }
        entries.sort_by(|a, b| (b.about.at, &b.about.id).cmp(&(a.about.at, &a.about.id)));
        entries
    }

    /// The folders on other drives that have something of this.
    pub fn elsewhere(&self) -> Vec<PathBuf> {
        let others = self.folders().into_iter().skip(1);
        others
            .filter(|above| !self.parts_in(above).is_empty())
            .collect()
    }

    /// Its own one is the first.
    fn folders(&self) -> Vec<PathBuf> {
        let others = self.drives.tops().into_iter().map(|top| top.join(TOP));
        let others = others.filter(|it| is_ours(it));
        iter::once(self.own.clone()).chain(others).collect()
    }

    /// What's in one of the folders, the oldest first.
    fn parts_in(&self, above: &Path) -> Vec<Part> {
        let folders = fs::read_dir(above).into_iter().flatten().flatten();
        let own = paths::real(&self.own).ok();
        let is_own = |part: &Part| above == self.own || paths::real(&part.list.owner).ok() == own;
        let parts = folders.filter_map(|it| Part::read(it.path()));
        let mut parts: Vec<Part> = parts.filter(is_own).collect();
        parts.sort_by_key(|part| part.list.about.at);
        parts
    }

    fn size_of(&self, above: &Path) -> u64 {
        let mut sizes = self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        let count = || self.parts_in(above).iter().map(Part::size).sum();
        *sizes.entry(above.into()).or_insert_with(count)
    }

    /// The end of an ID, with as many digits as it takes to tell it from all others.
    pub fn short<'a>(&self, id: &'a str) -> &'a str {
        let names = |above: &PathBuf| fs::read_dir(above).into_iter().flatten().flatten();
        let names = self.folders().iter().flat_map(names).collect::<Vec<_>>();
        let names = names
            .iter()
            .map(|it| it.file_name().to_string_lossy().into_owned());
        let others: Vec<String> = names.filter(|name| name != id).collect();
        let is_unique = |end: &&str| !others.iter().any(|other| other.ends_with(end));
        let mut ends = (6..id.len()).filter_map(|digits| id.get(id.len() - digits..));
        ends.find(is_unique).unwrap_or(id)
    }

    /// Puts these files back where they were. Whatever is there now is kept first, as if a command had taken
    /// it away.
    pub fn restore(
        &self,
        entry: &mut Entry,
        is_wanted: impl Fn(&Kept) -> bool,
        about: About,
    ) -> Vec<(Kept, Back)> {
        let mut done = Vec::new();
        let mut in_the_way = Vec::new();
        for kept in entry.files().filter(|kept| is_wanted(kept)) {
            let now = fs::symlink_metadata(&kept.path).ok();
            if let Some(now) = now.filter(|now| now.is_file() && !kept.is_same(&kept.path)) {
                in_the_way.push(File {
                    path: kept.path.clone(),
                    size: now.len(),
                    modified: now.modified().ok(),
                    is_named: true,
                    needs_copy: false,
                    may_need_copy: false,
                    only_moves: false,
                    is_guess: false,
                    is_here: true,
                });
            }
        }
        let found = Found {
            files: in_the_way,
            ..Found::default()
        };
        let pending = self.keep(about, found);
        for part in &mut entry.parts {
            let is_over = part.list.is_over;
            part.list.files.retain(|kept| {
                if !is_wanted(kept) {
                    return true;
                }
                let missed = pending.missed().find(|it| it.path == kept.path);
                let back = match missed {
                    Some(NotSaved { why, .. }) => {
                        Back::Failed(format!("what's there now can't be saved: {why}"))
                    }
                    None => kept.put_back(is_over),
                };
                let is_back = !matches!(back, Back::Failed(_));
                done.push((kept.clone(), back));
                !(is_back && is_over)
            });
            if part.list.files.is_empty() {
                part.list
                    .folders
                    .iter()
                    .for_each(|it| drop(create_folders(it)));
            }
            self.put_down(part);
        }
        let saved = self.settle(pending).saved;
        // What was there can also be in what's there now, such as nothing at all.
        for (kept, back) in &mut done {
            if *back == Back::Exchanged && !saved.contains(&kept.path) {
                *back = Back::Restored;
            }
        }
        done
    }

    /// Deletes everything of a command.
    pub fn delete(&self, entry: &Entry) {
        entry.parts.iter().for_each(|part| self.delete_part(part));
    }

    /// Ends what somebody has begun and never finished, and deletes what's too old, or what a drive has no
    /// more room for. `is_running` says whether a call isn't over yet.
    pub fn clean(&self, now: SystemTime, is_running: impl Fn(&str) -> bool) {
        for above in self.folders() {
            for mut part in self.parts_in(&above) {
                let age = now
                    .duration_since(time(part.list.about.at))
                    .unwrap_or_default();
                let is_over = part.list.is_over || is_running(&part.list.about.id);
                match () {
                    () if age > LONGEST => self.delete_part(&part),
                    () if !is_over && age > UNFINISHED => self.finish(&mut part, &mut Vec::new()),
                    () => {}
                }
            }
            // Without a list that anybody can read, it can be from a later version, or nobody got further.
            for folder in fs::read_dir(&above).into_iter().flatten().flatten() {
                let changed = folder.metadata().and_then(|it| it.modified()).ok();
                let age = changed.and_then(|changed| now.duration_since(changed).ok());
                let is_old = age.is_some_and(|age| age > LONGEST);
                if is_old && is_id(&folder.file_name()) && Part::read(folder.path()).is_none() {
                    let _ = fs::remove_dir_all(folder.path());
                }
            }
            self.make_room(&above);
            let mut sizes = self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
            sizes.remove(&above);
        }
    }

    /// If a drive is nearly full, the oldest ones go, until all others together are only a small part of what's
    /// free. That little doesn't help anybody, and otherwise nothing would be saved on such a drive.
    fn make_room(&self, above: &Path) {
        let parts = self.parts_in(above);
        let mut size: u64 = parts.iter().map(Part::size).sum();
        for part in parts.iter().filter(|part| part.list.is_over) {
            let space = self.drives.space(above);
            let is_full = space
                .is_ok_and(|(free, all)| free < LEAST_FREE.min(all / SHARE) && size > free / SHARE);
            if !is_full {
                return;
            }
            size -= part.size();
            self.delete_part(part);
        }
    }
}

impl Pending {
    /// What can get lost although everything was done to save it.
    pub fn missed(&self) -> impl Iterator<Item = &NotSaved> {
        self.missed.iter().map(|it| &it.what)
    }
}

impl Missed {
    fn file(file: &File, why: String) -> Self {
        Self {
            what: NotSaved {
                path: file.path.clone(),
                why,
            },
            before: Some((file.size, file.modified.and_then(millis))),
        }
    }

    fn is_gone(&self) -> bool {
        let now = fs::symlink_metadata(&self.what.path).ok();
        // Of a folder, nobody knows what was in it.
        now.is_none_or(|now| {
            let now = (now.len(), now.modified().ok().and_then(millis));
            self.before.is_some_and(|before| before != now)
        })
    }
}

impl Entry {
    pub fn files(&self) -> impl Iterator<Item = &Kept> {
        self.parts.iter().flat_map(|part| &part.list.files)
    }

    /// The files that somebody means with a name that they've given in a folder: this one, or everything in it.
    /// If there's none, it's the same where the command has run, or the end of a path.
    pub fn named(&self, name: &str, from: &Path) -> Vec<PathBuf> {
        let all = |is_it: &dyn Fn(&PathBuf) -> bool| -> Vec<PathBuf> {
            let paths = self.files().map(|kept| kept.path.clone());
            paths.filter(is_it).collect()
        };
        for folder in [from, &self.about.folder] {
            let place = paths::target(&paths::absolute(folder, name));
            let found = all(&|path| place.as_ref().is_ok_and(|place| paths::is_in(path, place)));
            if !found.is_empty() {
                return found;
            }
        }
        all(&|path| path.ends_with(name))
    }
}

impl Part {
    fn read(folder: PathBuf) -> Option<Self> {
        let list: List = serde_json::from_slice(&fs::read(folder.join(LIST)).ok()?).ok()?;
        // It says what to move or delete, so all of that has to be here.
        let is_in_there =
            |path: &PathBuf| path.parent() == Some(&folder) && path.file_name().is_some();
        let is_here = |kept: &Kept| {
            let mut places = kept.link.iter().chain([&kept.place]);
            places.all(is_in_there) && kept.path.is_absolute()
        };
        let is_right = folder.file_name() == Some(OsStr::new(&list.about.id))
            && list.files.iter().all(is_here);
        is_right.then_some(Self {
            folder,
            list,
            left: (0, 0, 0),
        })
    }

    /// Where the next file goes.
    fn place_of(&self, path: &Path) -> PathBuf {
        let name = simple(path.file_name().unwrap_or_default());
        self.folder
            .join(format!("{}-{name}", self.list.files.len()))
    }

    /// Whoever reads it sees the old list or the new one.
    fn write(&self) -> io::Result<()> {
        let new = self.folder.join(NEW_LIST);
        fs::write(&new, serde_json::to_vec_pretty(&self.list)?)?;
        patiently(|| fs::rename(&new, self.folder.join(LIST)))
    }

    fn size(&self) -> u64 {
        self.list.files.iter().map(|kept| kept.size).sum()
    }

    fn delete(&self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

#[derive(PartialEq)]
enum State {
    /// Still at its place, or it has only moved.
    IsThere,
    Lost,
    /// It's gone, but what's here isn't what was in it before the command either, and this says why.
    Changed(&'static str),
}

impl Kept {
    /// What has become of it after a command.
    fn state(&self) -> State {
        let now = system::look(&self.place).and_then(|here| {
            let about = fs::symlink_metadata(&self.place)?;
            Ok((here.names, about.len(), about.modified().ok()))
        });
        let Ok((names, size, modified)) = now else {
            return State::Changed("this has also deleted what was saved");
        };
        let is_as_before = size == self.size && modified.and_then(millis) == self.modified;
        let has_moved = |names: u64| names > self.names;
        match self.is_in(&self.path) {
            // If the command can't write into it, that was somebody else.
            true if self.is_copy || is_as_before || !self.is_unsafe => State::IsThere,
            false if self.is_copy => {
                let link = self.link.as_ref().filter(|link| self.is_in(link));
                let now = link.and_then(|link| system::look(link).ok());
                match now.is_some_and(|now| has_moved(now.names)) {
                    true => State::IsThere,
                    false => State::Lost,
                }
            }
            // If it's larger, something was most likely added to it.
            false if has_moved(names) && (is_as_before || !self.is_unsafe && size > self.size) => {
                State::IsThere
            }
            _ if !is_as_before => State::Changed("this has written into it first"),
            _ => State::Lost,
        }
    }

    fn is_same(&self, path: &Path) -> bool {
        let size = |path: &Path| fs::metadata(path).ok().map(|it| it.len());
        size(path) == size(&self.place) && self.is_in(path)
    }

    /// Whether a path has this file, or one that begins with the same content. If something was only added to
    /// it, nothing is lost.
    fn is_in(&self, path: &Path) -> bool {
        let looks = system::look(path).ok().zip(system::look(&self.place).ok());
        let is_itself = looks
            .is_some_and(|(there, here)| (there.drive, there.number) == (here.drive, here.number));
        let size = |path: &Path| fs::metadata(path).ok().filter(fs::Metadata::is_file);
        let is_likely = || {
            let sizes = size(path).zip(size(&self.place));
            sizes.is_some_and(|(there, here)| (here.len()..=MOST_COPIED).contains(&there.len()))
        };
        let has_all = || match self.hash {
            // A virus scanner looks at each new file when somebody opens it. So nobody opens a copy.
            Some(_) => Some(hash_of(path, self.size) == self.hash),
            None => Some(
                fs::read(path)
                    .ok()?
                    .starts_with(&fs::read(&self.place).ok()?),
            ),
        };
        is_itself || is_likely() && has_all() == Some(true)
    }

    /// `is_last` says whether it's gone here then.
    fn put_back(&self, is_last: bool) -> Back {
        if self.is_same(&self.path) {
            let _ = is_last.then(|| fs::remove_file(&self.place));
            return Back::IsThere;
        }
        let was_there = fs::symlink_metadata(&self.path);
        if was_there.as_ref().is_ok_and(|it| !it.is_file()) {
            return Back::Failed("something else has this name now".into());
        }
        let put = || {
            let above = self.path.parent().unwrap_or(&self.path);
            let is_there = |folder: &&Path| fs::symlink_metadata(folder).is_ok();
            if !above.ancestors().find(is_there).is_some_and(has_no_links) {
                return Err(io::Error::other(
                    "its folder is a link to another place now",
                ));
            }
            create_folders(above)?;
            // Otherwise, a program of a stranger could still turn it into a link.
            #[cfg(windows)]
            let _held = patiently(|| paths::held::hold(above))?;
            // A copy belongs to whoever may open the folder here, and a new one to whoever may open that one.
            if is_last && !self.is_copy {
                return patiently(|| fs::rename(&self.place, &self.path));
            }
            // With a name that they know, there could be a link already.
            let name = RandomState::new().hash_one(&self.path);
            let new = self.path.with_file_name(format!(".sepulkit-{name:x}"));
            let copied = copy(&self.place, &new, self.modified.map(time));
            copied
                .and_then(|()| fs::rename(&new, &self.path))
                .inspect_err(|_| {
                    let _ = fs::remove_file(&new);
                })?;
            let _ = is_last.then(|| fs::remove_file(&self.place));
            Ok(())
        };
        match put() {
            Ok(()) if was_there.is_ok() => Back::Exchanged,
            Ok(()) => Back::Restored,
            Err(error) => Back::Failed(error.to_string()),
        }
    }
}

/// The same for files that begin with the same content. Nobody gains anything from another one that has it, too.
fn hash_of(file: &Path, size: u64) -> Option<u64> {
    let mut content = Vec::new();
    let file = fs::File::open(file).ok()?;
    file.take(size).read_to_end(&mut content).ok()?;
    let mut hasher = DefaultHasher::new();
    hasher.write(&content);
    Some(hasher.finish())
}

/// If a folder is a link by now, or one above it, somebody could lead a file to anywhere.
fn has_no_links(folder: &Path) -> bool {
    let real = paths::real(folder);
    real.is_ok_and(|real| paths::is_in(&real, folder) && paths::is_in(folder, &real))
}

/// Makes a folder, and those above it. Nobody knows any more who could open them, so on Unix, only the user
/// can. On Windows, it's whoever can open the one above.
fn create_folders(folder: &Path) -> io::Result<()> {
    match cfg!(windows) {
        true => fs::create_dir_all(folder),
        false => place::create(folder),
    }
}

/// Makes the folder at the top of a drive.
fn make_top(top: &Path) -> io::Result<PathBuf> {
    let folder = top.join(TOP);
    // Then `git add` would take along what's in there, such as a password that git should ignore.
    if fs::symlink_metadata(top.join(".git")).is_ok() {
        return Err(io::Error::other("a repository is at the top of this drive"));
    }
    if fs::symlink_metadata(&folder).is_err() {
        place::create(&folder)?;
        system::hide(&folder)?;
    }
    match is_ours(&folder) {
        true => Ok(folder),
        false => Err(io::Error::other(format!(
            "others can open {}",
            folder.display()
        ))),
    }
}

/// Everybody can make something at the top of a drive. A link could lead to what the system runs when it
/// starts, and whoever owns the folder could read what's in it.
fn is_ours(folder: &Path) -> bool {
    let is_folder = fs::symlink_metadata(folder).is_ok_and(|about| about.is_dir());
    is_folder && place::is_private(folder)
}

fn copy(from: &Path, to: &Path, modified: Option<SystemTime>) -> io::Result<()> {
    // On a full disk, half of it could stay there.
    fs::copy(from, to).inspect_err(|_| drop(fs::remove_file(to)))?;
    // On Windows, a copy has the time of the first one anyway.
    if let Some(modified) = modified.filter(|_| cfg!(unix)) {
        let _ = fs::File::open(to).and_then(|file| file.set_modified(modified));
    }
    Ok(())
}

/// Whether a folder can only be from here. The one above could have been somebody's before.
fn is_id(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let parts = name.split('-').map(str::len);
    let is_part = |char: char| char.is_ascii_hexdigit() || char == '-';
    parts.eq([8, 4, 4, 4, 12]) && name.chars().all(is_part)
}

/// A person who looks into the folder should recognise it.
fn simple(name: &OsStr) -> String {
    const LONGEST: usize = 60;
    let name = name.to_string_lossy();
    let is_simple = |char: &char| char.is_ascii_alphanumeric() || "._-".contains(*char);
    let start = name.chars().count().saturating_sub(LONGEST);
    let name: String = name.chars().skip(start).filter(is_simple).collect();
    // Windows leaves out a dot at the end.
    name.trim_end_matches('.').into()
}

fn millis(time: SystemTime) -> Option<u64> {
    let since = time.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_millis()).ok()
}

fn time(millis: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis)
}

/// Tries again for a moment, because a virus scanner may be looking at it.
fn patiently<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 0;
    loop {
        match action() {
            Err(error)
                if cfg!(windows) && tries < 20 && error.kind() != io::ErrorKind::NotFound =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            done => return done,
        }
    }
}
