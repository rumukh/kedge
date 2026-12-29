//! The images of conversations, as files on the phone.
//!
//! Kotlin decodes them itself, and only as large as they're shown. So nothing large goes over the
//! border between the two halves: Kotlin gets the path of a file. All of them are in a folder where
//! Android can delete them at any time. The device still has them.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use sepulkit_desktop::key::HostId;
use sepulkit_link::{extension::is_missing, save};
use sepulkit_transcript::gallery::{self, Source};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::rows::is_false;

/// If all of them need more than this, in bytes, the oldest ones go.
pub const MOST: u64 = 200 << 20;

/// Kotlin only asks for images whose longer side has at most so many pixels, or for all of them. With
/// more steps, the same image would be loaded and saved more often.
pub const SIZES: [u32; 4] = [256, 512, 1024, 2048];

/// An image for Kotlin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    /// What the two halves call it. It's also the name of its file.
    pub id: String,
    /// It's never empty.
    pub name: String,
    /// In pixels, if somebody has said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    /// It's gone for good, so there's only its name and the reason to see.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_missing: bool,
}

impl Image {
    pub fn new(image: &gallery::Image, host: &HostId) -> Self {
        Self {
            id: id(host, &image.source),
            name: image.name.clone(),
            size: image.size,
            is_missing: matches!(&image.source, Source::Far(read) if is_missing(&read.uri)),
        }
    }
}

/// The same address can mean something else on another device.
pub fn id(host: &HostId, source: &Source) -> String {
    let content = match source {
        Source::Far(read) => read.name(),
        Source::Here(data) => data.base64.to_string(),
    };
    hash(format!("{} {content}", host.file_name()).as_bytes())
}

/// What the file of an image is called, if its longer side has at most so many pixels.
pub fn file_name(id: &str, most: Option<u32>) -> String {
    most.map_or_else(|| id.to_owned(), |most| format!("{id}-{most}"))
}

/// The names of all files that have enough pixels, the smallest one first.
pub fn names_of_larger(id: &str, most: Option<u32>) -> Vec<String> {
    let sizes = most.into_iter().flat_map(|most| {
        let larger = SIZES.into_iter().filter(move |size| *size > most);
        [most].into_iter().chain(larger)
    });
    let sizes = sizes.map(Some).chain([None]);
    sizes.map(|size| file_name(id, size)).collect()
}

/// Sepulkit's host calls an image by its [`hash`]. So the phone knows its own ones again, and doesn't
/// have to load what it has just sent. They have that name as a file, too.
pub fn own(source: &Source) -> Option<&str> {
    let Source::Far(read) = source else {
        return None;
    };
    let (_, name) = read.uri.rsplit_once('/')?;
    let is_hash = name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_hash.then_some(name)
}

/// As the store and the host call a content.
pub fn hash(content: &[u8]) -> String {
    let hash = Sha256::digest(content);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Blocks.
pub fn write(file: &Path, content: &[u8]) -> Result<(), String> {
    let folder = file.parent().unwrap_or(file);
    let written = fs::create_dir_all(folder).and_then(|()| save::replace(file, content));
    written.map_err(|error| format!("There's no space for this picture. {error}"))
}

/// Deletes those that nobody has loaded for the longest time, until the others have enough space.
/// Blocks.
pub fn make_room(folder: &Path, most: u64) -> io::Result<()> {
    let files = match fs::read_dir(folder) {
        // Nobody has looked at a picture yet.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    let mut all: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for file in files {
        let file = file?;
        let about = file.metadata()?;
        all.push((about.modified()?, about.len(), file.path()));
    }
    all.sort_unstable();
    let mut size: u64 = all.iter().map(|(_, size, _)| size).sum();
    for (_, length, path) in all {
        if size <= most {
            break;
        }
        fs::remove_file(path)?;
        size -= length;
    }
    Ok(())
}

/// Somebody needs this one, so it isn't among the oldest any more. Returns whether it's there. Blocks.
pub fn use_again(file: &Path) -> bool {
    let Ok(open) = fs::File::options().write(true).open(file) else {
        return false;
    };
    let age = open.metadata().and_then(|about| about.modified());
    let age = age.map(|then| then.elapsed().unwrap_or_default());
    if age.is_ok_and(|age| age > Duration::from_secs(3600)) {
        let _ = open.set_modified(SystemTime::now());
    }
    true
}

#[cfg(test)]
mod tests {
    use sepulkit_transcript::contents::Read;

    use super::*;

    #[test]
    fn the_same_address_on_another_device_is_another_image() {
        let host = |id: &str| serde_json::from_str::<HostId>(&format!("\"{id}\"")).unwrap();
        let far = |uri: &str, nonce| Source::Far(Read::whole(uri, nonce));
        let id = |host: &HostId, source: &Source| super::id(host, source);
        let (a, b) = (host("ab12"), host("cd34"));
        let first = id(&a, &far("sepulkit-blob:/1", None));
        assert_eq!(first, id(&a, &far("sepulkit-blob:/1", None)));
        assert_ne!(first, id(&b, &far("sepulkit-blob:/1", None)));
        assert_ne!(first, id(&a, &far("sepulkit-blob:/1", Some("2"))));
        assert!(first.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    }

    #[test]
    fn a_larger_one_is_good_enough() {
        assert_eq!(names_of_larger("ab", None), ["ab"]);
        assert_eq!(
            names_of_larger("ab", Some(512)),
            ["ab-512", "ab-1024", "ab-2048", "ab"]
        );
        assert_eq!(names_of_larger("ab", Some(3000)), ["ab-3000", "ab"]);
    }

    #[test]
    fn the_phone_knows_what_it_has_sent() {
        let own = |uri: &str| {
            let source = Source::Far(Read::whole(uri, None));
            super::own(&source).map(str::to_owned)
        };
        let hash = hash(b"a picture");
        assert_eq!(own(&format!("sepulkit-content:/blob/{hash}")), Some(hash));
        assert_eq!(own("sepulkit-content:/blob/1"), None);
        assert_eq!(own(&format!("other:/{}/..", "a".repeat(64))), None);
    }

    #[test]
    fn the_oldest_images_make_room() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str| folder.path().join(name);
        for (age, name) in ["a", "b", "c", "d"].iter().enumerate() {
            write(&file(name), &[0; 100]).unwrap();
            let open = fs::File::options().write(true).open(file(name)).unwrap();
            let time = SystemTime::now() - Duration::from_secs(10_000 * (9 - age as u64));
            open.set_modified(time).unwrap();
        }
        assert!(use_again(&file("a")));
        assert!(!use_again(&file("x")));
        make_room(folder.path(), 250).unwrap();
        let left = ["a", "b", "c", "d"].map(|name| file(name).exists());
        assert_eq!(left, [true, false, false, true]);
        make_room(folder.path(), 250).unwrap();
        assert!(file("d").exists());
    }
}
