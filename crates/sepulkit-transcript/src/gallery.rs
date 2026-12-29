//! The images of a conversation: what a row says about them, and where each of them goes.
//!
//! A row never has their content, because that can be many megabytes. [`album`](crate::album) knows
//! which of them are loaded. The place of an image doesn't depend on that, so nothing moves when it
//! arrives.
//!
//! Everything here is in multiples of the font's size, so that images grow with the text.

use std::{
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use ahp_types::{
    commands::{ContentEncoding, ResourceReadParams, ResourceReadResult},
    common::Uri,
    state::{MessageAttachment, ResourceResponsePart, ToolResultContent},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::extension::{self, ImageExtra, ImageInText};

use crate::{contents::Read, safe};

/// The space between two images.
const GAP: f32 = 0.4;

/// How high an image is at most, if it's the only one, if there are two or three of them, and if there
/// are more.
const ALONE: f32 = 22.0;
const FEW: f32 = 15.0;
const MANY: f32 = 11.0;

/// People like to see two images next to each other, for example what was before and what's now. So
/// they get smaller for that, but not smaller than this share of their size.
const SMALLER: f32 = 0.75;

/// No image is wider than this, because no line of text is either.
const WIDEST: f32 = 54.0;

/// Nobody could hit something that's smaller.
const LEAST: f32 = 1.8;

/// An image whose size nobody knows gets a place with these proportions. It stays like that when the
/// image is there, so that nothing moves.
const USUAL: f32 = 1.5;

/// The place of an image that will never be there. All it needs is a line for its name, and one that
/// says why.
const MISSING: (f32, f32) = (24.0, 3.4);

/// The place of an image that the agent has only looked at. It's narrower if there's no space for
/// three of them.
const CELL: (f32, f32) = (8.0, 5.4);
const NARROW_CELL: f32 = 5.0;

/// Images that belong together.
#[derive(Clone, Debug, PartialEq)]
pub struct Gallery {
    pub kind: Kind,
    /// Never empty.
    pub images: Vec<Image>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// They're for the user, so they're as large as there's space, up to a limit.
    Large,
    /// The agent has only looked at them. There can be a hundred in a row, so they're small and never
    /// need more than one line. The newest ones are visible, and the others are only counted.
    Strip,
}

/// What's known about an image without its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub source: Source,
    /// It's never empty, and it can be shown as it is.
    pub name: String,
    /// In pixels, if somebody has said it.
    pub size: Option<(u32, u32)>,
}

/// Where the content is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The host has it.
    Far(Read),
    /// In the chat itself. Sepulkit's host never does that, but others can.
    Here(Data),
}

/// The content of an image in Base64. It's cheap to clone and to compare.
#[derive(Clone)]
pub struct Data {
    pub base64: Arc<str>,
    hash: u64,
}

impl Data {
    fn new(base64: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        base64.hash(&mut hasher);
        Self {
            base64: base64.into(),
            hash: hasher.finish(),
        }
    }

    /// `None` if it's damaged.
    pub fn content(&self) -> Option<Vec<u8>> {
        from_base64(&self.base64)
    }
}

/// The content of an image that the host has sent, or `None` if it's damaged.
pub fn content(result: &ResourceReadResult) -> Option<Vec<u8>> {
    match result.encoding {
        ContentEncoding::Utf8 => Some(result.data.clone().into_bytes()),
        _ => from_base64(&result.data),
    }
}

fn from_base64(data: &str) -> Option<Vec<u8>> {
    BASE64_STANDARD.decode(data.trim()).ok()
}

impl PartialEq for Data {
    fn eq(&self, other: &Self) -> bool {
        (self.hash, self.base64.len()) == (other.hash, other.base64.len())
    }
}

impl Eq for Data {}

impl Hash for Data {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

impl fmt::Debug for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Data({} bytes)", self.base64.len())
    }
}

/// An image that somebody is about to see, so it has to be loaded.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Order {
    pub read: Read,
    /// It isn't shown with more pixels than these, so a smaller version of it is enough.
    pub most: (u32, u32),
}

impl Order {
    /// The parameters of AHP's `resourceRead`. `channel` is the one of the chat.
    pub fn params(&self, channel: Uri) -> ResourceReadParams {
        self.read.params_for(channel, ContentEncoding::Base64)
    }
}

/// Images that the user wants to see large, one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// Never empty.
    pub images: Vec<Image>,
    /// The one that comes first.
    pub at: usize,
}

/// The place of an image, from the left and the top of its gallery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Where everything goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Places {
    /// The images that are shown: their number, and where each one is.
    pub images: Vec<(usize, Place)>,
    /// How many come before them, and where that's written.
    pub hidden: Option<(usize, Place)>,
    pub height: f32,
}

/// How much is shown of a name, in characters.
const LONGEST_NAME: usize = 200;

impl Source {
    /// `None` if nobody may load it from there: nothing comes from the web, and a file could be on
    /// another computer.
    pub fn new(uri: &str, nonce: Option<&str>) -> Option<Self> {
        let (scheme, rest) = uri.split_once(':')?;
        match &*scheme.to_ascii_lowercase() {
            "http" | "https" | "file" => None,
            "data" => {
                let (kind, data) = rest.split_once(',')?;
                let kind = kind.strip_suffix(";base64")?;
                is_image(kind).then(|| Self::Here(Data::new(data)))
            }
            _ => Some(Self::Far(Read::whole(uri, nonce))),
        }
    }
}

impl Image {
    pub fn new(source: Source, name: &str, size: Option<(u32, u32)>) -> Self {
        let name = safe::line(name);
        let name = safe::short(name.trim(), LONGEST_NAME);
        Self {
            source,
            name: match name.is_empty() {
                true => "Image".to_owned(),
                false => name.into_owned(),
            },
            size: size.filter(|(width, height)| *width > 0 && *height > 0),
        }
    }

    /// The image that comes with a message, if this is one.
    pub fn attached(attachment: &MessageAttachment) -> Option<Self> {
        let (source, name, meta) = match attachment {
            MessageAttachment::Resource(it) => {
                let kind = it.content_type.as_deref().unwrap_or_default();
                let is_it = is_image(kind) || it.display_kind.as_deref() == Some("image");
                let source = Source::new(&it.uri, it.nonce.as_deref()).filter(|_| is_it);
                (source?, &it.label, &it.meta)
            }
            MessageAttachment::EmbeddedResource(it) if is_image(&it.content_type) => {
                (Source::Here(Data::new(&it.data)), &it.label, &it.meta)
            }
            _ => return None,
        };
        let size: Option<ImageExtra> = extension::from_meta(meta.as_ref());
        Some(Self::new(
            source,
            name,
            size.map(|it| (it.width, it.height)),
        ))
    }

    /// The same for a part of an answer. `about` is what its address says about it.
    pub fn shown(part: &ResourceResponsePart, about: Option<&ImageInText>) -> Option<Self> {
        let is_it = is_image(part.content_type.as_deref()?);
        let uri = about.map_or(&part.uri, |about| &about.content);
        let source = Source::new(uri, part.nonce.as_deref()).filter(|_| is_it)?;
        let address = about.map_or("", |about| &about.address);
        let name = address.rsplit(['/', '\\']).next().unwrap_or_default();
        let size = about.and_then(|about| about.size);
        Some(Self::new(
            source,
            name,
            size.map(|it| (it.width, it.height)),
        ))
    }

    /// Whether it's certain that nobody will ever see it.
    fn is_missing(&self) -> bool {
        matches!(&self.source, Source::Far(read) if extension::is_missing(&read.uri))
    }

    /// With this name, if it isn't empty.
    pub fn named(self, name: &str) -> Self {
        match name.trim().is_empty() {
            true => self,
            false => Self::new(self.source, name, self.size),
        }
    }

    /// The same for something that a call has returned.
    pub fn returned(part: &ToolResultContent, name: &str) -> Option<Self> {
        let source = match part {
            ToolResultContent::Resource(it) if is_image(it.content_type.as_deref()?) => {
                Source::new(&it.uri, it.nonce.as_deref())?
            }
            ToolResultContent::EmbeddedResource(it) if is_image(&it.content_type) => {
                Source::Here(Data::new(&it.data))
            }
            _ => return None,
        };
        Some(Self::new(source, name, None))
    }
}

/// Whether this type stands for an image. Sepulkit can't show all of them, but it says so then.
pub fn is_image(content_type: &str) -> bool {
    let kind = content_type.get(.."image/".len());
    kind.is_some_and(|kind| kind.eq_ignore_ascii_case("image/"))
}

impl Kind {
    /// Whether the images of a call are for the user, because the agent has made them, or whether it
    /// has only looked at them. Only the name of the tool says that, such as `generate_image`.
    pub fn of_tool(name: &str) -> Self {
        const MADE: [&str; 16] = [
            "create",
            "creates",
            "creation",
            "design",
            "draw",
            "edit",
            "edits",
            "gen",
            "generate",
            "generates",
            "generation",
            "generator",
            "make",
            "paint",
            "plot",
            "render",
        ];
        const IMAGES: [&str; 14] = [
            "art",
            "chart",
            "diagram",
            "drawing",
            "graph",
            "illustration",
            "image",
            "images",
            "logo",
            "photo",
            "photos",
            "picture",
            "pictures",
            "plot",
        ];
        let mut name_words = String::new();
        let mut before = ' ';
        for char in name.chars() {
            if char.is_uppercase() && before.is_lowercase() {
                name_words.push(' ');
            }
            name_words.push(char);
            before = char;
        }
        let words = name_words.to_lowercase();
        let has = |all: &[&str]| {
            let mut words = words.split(|char: char| !char.is_alphanumeric());
            words.any(|word| all.contains(&word))
        };
        match has(&MADE) && has(&IMAGES) || has(&["imagegen"]) {
            true => Self::Large,
            false => Self::Strip,
        }
    }
}

impl Gallery {
    pub fn places(&self, width: f32, font: f32) -> Places {
        places(self.kind, &self.images, width, font)
    }
}

/// Finds the place for each of these images. `width` is the space for all of them, and `font` is the
/// size of the text around them.
pub fn places(kind: Kind, images: &[Image], width: f32, font: f32) -> Places {
    let width = width.max(1.0);
    match kind {
        Kind::Large => large(images, width.min(WIDEST * font), font),
        Kind::Strip => strip(images.len(), width, font),
    }
}

/// How large the images can get, in pixels of the screen. More of them would be too small for anybody
/// to see. `density` is how many of them there are for one of the window.
pub fn most(kind: Kind, count: usize, font: f32, density: f32) -> (u32, u32) {
    let (width, height) = match kind {
        Kind::Large => (WIDEST, highest(count)),
        Kind::Strip => CELL,
    };
    let pixels = |size: f32| (size * font * density).ceil().max(1.0) as u32;
    (pixels(width), pixels(height))
}

/// The size of an image that's as large as possible in this space, but never larger than it is.
pub fn fit(size: (u32, u32), (width, height): (f32, f32)) -> (f32, f32) {
    let (real_width, real_height) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let factor = (width / real_width).min(height / real_height).min(1.0);
    (real_width * factor, real_height * factor)
}

fn highest(count: usize) -> f32 {
    match count {
        0 | 1 => ALONE,
        2 | 3 => FEW,
        _ => MANY,
    }
}

fn large(images: &[Image], width: f32, font: f32) -> Places {
    let (gap, least) = (GAP * font, LEAST * font);
    let highest = highest(images.len()) * font;
    let sizes = images.iter().map(|image| {
        let size = match image.size {
            Some(size) => fit(size, (width, highest)),
            None if image.is_missing() => (MISSING.0 * font, MISSING.1 * font),
            None => {
                let width = width.min(highest * USUAL);
                (width, width / USUAL)
            }
        };
        (size.0.max(least).min(width), size.1.max(least))
    });
    let sizes: Vec<(f32, f32)> = sizes.collect();
    let mut places = Vec::with_capacity(images.len());
    let (mut start, mut y) = (0, 0.0);
    while start < sizes.len() {
        // How much smaller the images have to be, so that all of them up to this one fit.
        let factor = |end: usize| {
            let needed: f32 = sizes[start..end].iter().map(|size| size.0).sum();
            let space = width - gap * (end - start - 1) as f32;
            (space / needed).min(1.0)
        };
        let ends = start + 2..=sizes.len();
        let end = ends.take_while(|end| factor(*end) >= SMALLER).last();
        let end = end.unwrap_or(start + 1);
        let factor = factor(end);
        let (mut x, mut line) = (0.0, 0.0_f32);
        for (index, size) in sizes[start..end].iter().enumerate() {
            let (width, height) = (size.0 * factor, size.1 * factor);
            let place = Place {
                x,
                y,
                width,
                height,
            };
            places.push((start + index, place));
            x += width + gap;
            line = line.max(height);
        }
        y += line + gap;
        start = end;
    }
    Places {
        images: places,
        hidden: None,
        height: (y - gap).max(0.0),
    }
}

fn strip(count: usize, width: f32, font: f32) -> Places {
    let gap = GAP * font;
    let (cell, height) = (CELL.0 * font, CELL.1 * font);
    let share = |columns: f32| (width - gap * (columns - 1.0)) / columns;
    let cell = cell.min(share(3.0).max(NARROW_CELL * font));
    // There's always space for one image and for how many there are besides it.
    let cell = cell.min(share(2.0)).max(1.0);
    let columns = ((width + gap) / (cell + gap) + 0.001).floor().max(2.0) as usize;
    let place = |column: usize| Place {
        x: column as f32 * (cell + gap),
        y: 0.0,
        width: cell,
        height,
    };
    let (hidden, first) = match count > columns {
        true => (count + 1 - columns, 1),
        false => (0, 0),
    };
    let shown = (hidden..count).enumerate();
    Places {
        images: shown
            .map(|(at, index)| (index, place(first + at)))
            .collect(),
        hidden: (hidden > 0).then(|| (hidden, place(0))),
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::Random;

    const FONT: f32 = 16.0;

    #[test]
    fn nothing_comes_from_the_web_or_from_another_computer() {
        for uri in [
            "https://example.com/a.png",
            "HTTP://example.com/a.png",
            "file://server/share/a.png",
            "file:///work/a.png",
            "data:text/html;base64,PGI+",
            "data:image/svg+xml,<svg/>",
            "a.png",
            "",
        ] {
            assert_eq!(Source::new(uri, None), None, "{uri}");
        }
        let far = Source::Far(Read::whole("x-sepulkit-content:/blob/12", Some("1")));
        let new = Source::new("x-sepulkit-content:/blob/12", Some("1"));
        assert_eq!(new, Some(far));
        let new = Source::new("data:image/png;base64,iVBO", None);
        assert_eq!(new, Some(Source::Here(Data::new("iVBO"))));
    }

    #[test]
    fn the_name_of_a_tool_says_whom_its_images_are_for() {
        for name in [
            "image_generation",
            "generate_image",
            "createImage",
            "text-to-image.generate",
            "openai-imagegen",
            "charts.plot",
        ] {
            assert_eq!(Kind::of_tool(name), Kind::Large, "{name}");
        }
        for name in [
            "read",
            "view",
            "browser_take_screenshot",
            "run_javascript",
            "get_image",
            "edit",
            "create",
            "render_page",
            "",
        ] {
            assert_eq!(Kind::of_tool(name), Kind::Strip, "{name}");
        }
    }

    fn image(size: Option<(u32, u32)>) -> Image {
        Image {
            source: Source::Here(Data::new("")),
            name: "a.png".into(),
            size,
        }
    }

    fn sizes(images: &[Option<(u32, u32)>], width: f32) -> Vec<(f32, f32)> {
        let images: Vec<Image> = images.iter().map(|size| image(*size)).collect();
        let places = places(Kind::Large, &images, width, FONT);
        let places = places.images.iter();
        places
            .map(|(_, place)| (place.width.round(), place.height.round()))
            .collect()
    }

    #[test]
    fn an_image_is_as_large_as_there_is_space() {
        for (size, width, expected) in [
            // A screenshot: what's visible of it is as high as possible.
            (Some((1920, 1080)), 864.0, (626.0, 352.0)),
            (Some((1920, 1080)), 400.0, (400.0, 225.0)),
            (Some((1080, 2400)), 864.0, (158.0, 352.0)),
            // It doesn't get larger than it is, but everybody can hit it.
            (Some((200, 100)), 864.0, (200.0, 100.0)),
            (Some((16, 16)), 864.0, (29.0, 29.0)),
            (Some((9000, 10)), 864.0, (864.0, 29.0)),
            (Some((0, 0)), 864.0, (29.0, 29.0)),
            (None, 864.0, (528.0, 352.0)),
            (None, 300.0, (300.0, 200.0)),
        ] {
            assert_eq!(sizes(&[size], width), [expected], "{size:?} in {width}");
        }
        // Nobody needs so much space for one that will never be there.
        let missing = Source::new(extension::MISSING, None).unwrap();
        let missing = [Image::new(missing, "a.png", None)];
        for (width, expected) in [(864.0, 384.0), (300.0, 300.0)] {
            let place = places(Kind::Large, &missing, width, FONT).images[0].1;
            assert_eq!((place.width, place.height.round()), (expected, 54.0));
        }
    }

    #[test]
    fn images_are_next_to_each_other_if_they_stay_large_enough() {
        let lines = |images: &[Option<(u32, u32)>], width: f32| {
            let images: Vec<Image> = images.iter().map(|size| image(*size)).collect();
            let places = places(Kind::Large, &images, width, FONT);
            let mut lines: Vec<(usize, f32)> = Vec::new();
            for (_, place) in &places.images {
                match lines.last_mut().filter(|_| place.x > 0.0) {
                    Some(line) => line.0 += 1,
                    None => lines.push((1, place.height.round())),
                }
            }
            lines
        };
        let screenshot = Some((1920, 1080));
        assert_eq!(lines(&[screenshot; 2], 864.0), [(2, 240.0)]);
        assert_eq!(lines(&[screenshot; 2], 700.0), [(2, 195.0)]);
        assert_eq!(lines(&[screenshot; 2], 500.0), [(1, 240.0), (1, 240.0)]);
        assert_eq!(lines(&[screenshot; 3], 864.0), [(2, 240.0), (1, 240.0)]);
        assert_eq!(lines(&[Some((1080, 2400)); 3], 864.0), [(3, 240.0)]);
        assert_eq!(
            lines(&[screenshot; 7], 864.0),
            [(3, 160.0), (3, 160.0), (1, 176.0)]
        );
    }

    #[test]
    fn a_strip_shows_the_newest_ones() {
        let strip = |count: usize, width: f32| {
            let images = vec![image(None); count];
            let places = places(Kind::Strip, &images, width, FONT);
            let shown: Vec<usize> = places.images.iter().map(|(index, _)| *index).collect();
            (places.hidden.map(|(count, _)| count), shown)
        };
        assert_eq!(strip(1, 864.0), (None, vec![0]));
        assert_eq!(strip(6, 864.0), (None, vec![0, 1, 2, 3, 4, 5]));
        assert_eq!(strip(7, 864.0), (Some(2), vec![2, 3, 4, 5, 6]));
        assert_eq!(strip(100, 864.0), (Some(95), vec![95, 96, 97, 98, 99]));
        // Also in a narrow window.
        assert_eq!(strip(100, 300.0), (Some(98), vec![98, 99]));
        assert_eq!(strip(100, 90.0), (Some(99), vec![99]));
        assert_eq!(strip(2, 90.0), (None, vec![0, 1]));
    }

    /// Whatever there is, nothing is above something else or outside, and all of it is there.
    #[test]
    fn everything_has_a_place_of_its_own() {
        let mut random = Random(3);
        for _ in 0..3_000 {
            let count = 1 + random.below(12);
            let images = (0..count).map(|_| {
                let side = |random: &mut Random| 1 + random.below(3_000) as u32;
                let size = (side(&mut random), side(&mut random));
                image((size.0 % 5 > 0).then_some(size))
            });
            let images: Vec<Image> = images.collect();
            let kind = [Kind::Large, Kind::Strip][random.below(2)];
            let width = 40.0 + random.below(900) as f32;
            let Places {
                images: shown,
                hidden,
                height,
            } = places(kind, &images, width, FONT);
            assert_eq!(shown.len() + hidden.map_or(0, |(count, _)| count), count);
            assert_eq!(shown.last().unwrap().0, count - 1);
            let mut all: Vec<Place> = shown.iter().map(|(_, place)| *place).collect();
            all.extend(hidden.map(|(_, place)| place));
            for (index, place) in all.iter().enumerate() {
                assert!(place.x >= 0.0 && place.x + place.width <= width + 0.01);
                assert!(place.y >= 0.0 && place.y + place.height <= height + 0.01);
                let is_apart = |other: &Place| {
                    place.x + place.width <= other.x
                        || other.x + other.width <= place.x
                        || place.y + place.height <= other.y
                        || other.y + other.height <= place.y
                };
                assert!(all[..index].iter().all(is_apart), "{all:?} in {width}");
            }
            // The graphics card gets all pixels that can be seen, and not many more.
            let most = most(kind, count, FONT, 1.0);
            for (_, place) in &shown {
                let (width, height) = (most.0 as f32 + 0.01, most.1 as f32 + 0.01);
                assert!(
                    place.width <= width && place.height <= height,
                    "{place:?} {most:?}"
                );
            }
        }
    }
}
