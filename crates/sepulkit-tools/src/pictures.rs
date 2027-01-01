//! Images and recordings that are only known by their path: in an answer, or in what another program has
//! recorded.
//!
//! Such a path can come from anywhere. So nobody contacts another computer for it, and only what really
//! is one of them counts, whatever the file is called.

mod named;

use std::{fs, io, path::Path, time::SystemTime};

use image::ImageFormat;

pub use self::named::{Finder, Named};
pub use crate::image::{Picture, Smaller, shrink};
use crate::{image as format, paths, recording};

/// Nothing that's larger is read.
pub const LARGEST: u64 = 20 << 20;

/// An image that can be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub content: Vec<u8>,
    pub media_type: &'static str,
    /// Width and height in pixels, when it's the right way up.
    pub size: (u32, u32),
    /// When somebody last wrote to the file, if the disk knows that.
    pub modified: Option<SystemTime>,
}

/// Whether a file with this name should be an image.
pub fn is_image(path: &str) -> bool {
    const ENDINGS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    ending.is_some_and(|ending| ENDINGS.iter().any(|it| it.eq_ignore_ascii_case(ending)))
}

/// Something that an answer can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub content: Vec<u8>,
    pub media_type: &'static str,
    /// The same as in [`Found`], for an image.
    pub size: Option<(u32, u32)>,
    /// How long it takes to hear it, for a recording that says so.
    pub millis: Option<u64>,
}

/// The same as [`find`], but it can also be a recording. Blocks.
pub fn find_shown(path: &Path) -> Option<Shown> {
    let (content, modified) = content_of(path, |path| fs::read(path))?;
    if format::format(&content).is_none() {
        let (media_type, millis) = recording::for_people(&content)?;
        return Some(Shown {
            content,
            media_type,
            size: None,
            millis,
        });
    }
    let image = image(content, modified)?;
    Some(Shown {
        content: image.content,
        media_type: image.media_type,
        size: Some(image.size),
        millis: None,
    })
}

/// Finds an image on this computer. `read` gets its content, because some files need care. Blocks.
pub fn find(path: &Path, read: impl FnOnce(&Path) -> io::Result<Vec<u8>>) -> Option<Found> {
    let (content, modified) = content_of(path, read)?;
    image(content, modified)
}

/// What's in a file on this computer, and when somebody last wrote to it.
fn content_of(
    path: &Path,
    read: impl FnOnce(&Path) -> io::Result<Vec<u8>>,
) -> Option<(Vec<u8>, Option<SystemTime>)> {
    if !path.is_absolute() || paths::other_computer(path, &[]).is_some() {
        return None;
    }
    let about = fs::metadata(path).ok()?;
    if !about.is_file() || about.len() > LARGEST {
        return None;
    }
    Some((read(path).ok()?, about.modified().ok()))
}

fn image(content: Vec<u8>, modified: Option<SystemTime>) -> Option<Found> {
    let media_type = match format::format(&content)? {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        _ => return None,
    };
    let size = size(&content)?;
    Some(Found {
        content,
        media_type,
        size,
        modified,
    })
}

/// Makes an image fit for every model. The error says what's wrong with it. Blocks.
pub fn for_models(content: Vec<u8>) -> Result<Picture, String> {
    let known = format::format(&content).ok_or("this isn't an image")?;
    format::prepare(content, known)
}

/// How large an image is when it's the right way up, in pixels. Nobody looks at more than its start.
pub fn size(content: &[u8]) -> Option<(u32, u32)> {
    format::size(content).filter(|(width, height)| *width > 0 && *height > 0)
}

impl Found {
    /// The same in a form that every model takes, or `None` if there's no such form. A server refuses
    /// everything else, and the image would stay in the conversation.
    pub fn for_models(self) -> Option<Self> {
        let known = format::format(&self.content)?;
        let picture = format::prepare(self.content, known).ok()?;
        Some(Self {
            size: size(&picture.bytes)?,
            content: picture.bytes,
            media_type: picture.media_type,
            modified: self.modified,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::RgbImage;

    use super::*;

    fn drawn(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let mut content = Cursor::new(Vec::new());
        RgbImage::new(width, height)
            .write_to(&mut content, format)
            .unwrap();
        content.into_inner()
    }

    #[test]
    fn only_images_on_this_computer_are_found() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("a.png"), drawn(30, 20, ImageFormat::Png)).unwrap();
        fs::write(path("b.txt"), drawn(3, 2, ImageFormat::Gif)).unwrap();
        fs::write(path("c.png"), "a text").unwrap();
        fs::create_dir(path("d.png")).unwrap();
        let found = |path: &Path| {
            let found = find(path, |path| fs::read(path))?;
            Some((found.media_type, found.size))
        };
        assert_eq!(found(&path("a.png")), Some(("image/png", (30, 20))));
        assert_eq!(found(&path("b.txt")), Some(("image/gif", (3, 2))));
        for name in ["c.png", "d.png", "e.png", "a.png/x.png"] {
            assert_eq!(found(&path(name)), None, "{name}");
        }
        // Nobody even asks for these.
        for path in [r"\\server\share\a.png", "a.png", "//server/share/a.png", ""] {
            let read = |_: &Path| panic!("{path} was read");
            assert_eq!(find(Path::new(path), read), None, "{path}");
        }
    }

    #[test]
    fn an_answer_can_also_show_recordings() {
        let recordings = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/recordings");
        let shown = |name: &str| {
            let shown = find_shown(&recordings.join(name))?;
            assert_eq!(shown.size, None, "{name}");
            Some((shown.media_type, shown.millis))
        };
        assert_eq!(shown("vorbis.ogg"), Some(("audio/ogg", Some(400))));
        assert_eq!(shown("tone.m4a"), Some(("audio/mp4", Some(423))));
        assert_eq!(shown("from-a-pipe.webm"), Some(("audio/webm", Some(401))));
        for film in ["film.mp4", "film.webm", "missing.ogg"] {
            assert_eq!(shown(film), None, "{film}");
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.ogg");
        fs::write(&path, drawn(30, 20, ImageFormat::Png)).unwrap();
        let image = find_shown(&path).unwrap();
        assert_eq!(
            (image.media_type, image.size),
            ("image/png", Some((30, 20)))
        );
    }

    #[test]
    fn a_name_says_whether_it_should_be_one() {
        for name in ["a.png", r"C:\x.y\B.JPEG", "/a/b.c.webp"] {
            assert!(is_image(name), "{name}");
        }
        for name in ["", "png", "a.svg", "/a.png/b", "a.png.txt"] {
            assert!(!is_image(name), "{name}");
        }
    }

    #[test]
    fn a_photo_can_lie_on_its_side() {
        let photo = drawn(40, 20, ImageFormat::Jpeg);
        assert_eq!(size(&photo), Some((40, 20)));
        // The smallest note from a camera that says it was held upright.
        let note = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let length = (note.len() as u16 + 2).to_be_bytes();
        let turned = [&photo[..2], b"\xff\xe1", &length, note, &photo[2..]].concat();
        assert_eq!(size(&turned), Some((20, 40)));
        assert_eq!(size(b"no image"), None);
    }

    #[test]
    fn models_get_what_they_can_take() {
        let found = |content: Vec<u8>| Found {
            size: size(&content).unwrap(),
            content,
            media_type: "image/png",
            modified: None,
        };
        let small = found(drawn(30, 20, ImageFormat::Png));
        assert_eq!(small.clone().for_models(), Some(small));
        let large = found(drawn(4_000, 400, ImageFormat::Png)).for_models();
        assert_eq!(large.unwrap().size, (2_000, 200));
        let mut damaged = found(drawn(30, 20, ImageFormat::Png));
        damaged.content.truncate(40);
        assert_eq!(damaged.for_models(), None);
    }
}
