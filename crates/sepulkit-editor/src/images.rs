//! Reads images that the user has pasted or dropped, and makes sure that a model can see them.
//!
//! This takes a while, so it's never done on the UI thread.

use std::io::Cursor;

use bytes::Bytes;
use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, RgbaImage,
    codecs::{
        bmp::{BmpDecoder, BmpEncoder},
        jpeg::JpegEncoder,
        png::{CompressionType, FilterType as PngFilter, PngEncoder},
    },
    imageops::FilterType,
    metadata::Orientation,
};
use sepulkit_core::blob::BlobId;
use sha2::{Digest, Sha256};

use crate::content::Image;

/// Copilot's models take up to 3 MB for one image.
const LARGEST: usize = 3 * 1024 * 1024;
/// Each request has all images of its conversation, and no server takes a request of any size. So a larger
/// file is also tried as a JPEG, as for the images that an agent looks at itself.
const LARGE_FILE: usize = 500_000;
/// With this, models read small text nearly as well as in a PNG.
const QUALITY: u8 = 90;
/// Some models take no larger ones, whatever their size in bytes.
const LONGEST_SIDE: u32 = 8_000;
/// Models make larger images smaller before they look at them, so nothing gets lost with this.
const USEFUL_SIDE: u32 = 2_048;

/// Enough for a photo with 200 million pixels.
const MOST_MEMORY: u64 = 800 * 1024 * 1024;

/// For the chip. It's shown smaller than this, but there are screens with small pixels.
pub const SMALL: (u32, u32) = (84, 56);
/// For a closer look.
pub const LARGE: (u32, u32) = (960, 720);

pub struct Loaded {
    pub image: Image,
    pub previews: Previews,
}

pub struct Previews {
    /// Exactly [`SMALL`], so its edges may be cut off.
    pub small: RgbaImage,
    /// At most [`LARGE`].
    pub large: RgbaImage,
}

/// An image that was copied in some program.
pub enum Source {
    /// The content of an image file.
    File(Bytes),
    /// What Windows calls a device-independent bitmap: a BMP file without its first 14 bytes.
    #[cfg_attr(not(windows), allow(dead_code))]
    Bitmap(Bytes),
}

/// An image as other programs want it.
pub struct ForOthers {
    pub png: Bytes,
    /// For those that only know bitmaps. It's like [`Source::Bitmap`], and nothing in it is transparent,
    /// because they'd show that in black.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub bitmap: Bytes,
}

/// `None` if it's not an image, or a damaged one.
pub fn for_others(content: Bytes) -> Option<ForOthers> {
    let (decoded, original) = decode(content)?;
    let opaque = on_white(&decoded);
    let mut bitmap = Vec::new();
    let encoder = BmpEncoder::new(&mut bitmap);
    let (width, height) = (opaque.width(), opaque.height());
    encoder
        .write_image(&opaque, width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    let png = match original {
        Some((content, "image/png")) => content,
        _ => png(&decoded)?.into(),
    };
    Some(ForOthers {
        png,
        bitmap: Bytes::from(bitmap).slice(FILE_HEADER..),
    })
}

/// The first bytes of a BMP file, which a copied bitmap doesn't have.
const FILE_HEADER: usize = 14;

/// The pixels of an image file, the right way round. The second part is the file with its type, if
/// models can take it as it is.
fn decode(content: Bytes) -> Option<(DynamicImage, Option<(Bytes, &'static str)>)> {
    let format = image::guess_format(&content).ok()?;
    let reader = ImageReader::with_format(Cursor::new(&content), format);
    let mut decoder = reader.into_decoder().ok()?;
    fits_into_memory(&decoder)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    // Not every model turns photos the right way round.
    let is_upright = orientation == Orientation::NoTransforms;
    let media_type = known_type(format).filter(|_| is_upright);
    let original = media_type.map(|media_type| (content, media_type));
    Some((decoded, original))
}

/// `None` if it's not an image, or a damaged one.
pub fn load(source: Source, name: Option<String>) -> Option<Loaded> {
    let (decoded, original) = match source {
        Source::File(content) => decode(content)?,
        Source::Bitmap(content) => {
            let decoder = BmpDecoder::new_without_file_header(Cursor::new(&content)).ok()?;
            fits_into_memory(&decoder)?;
            let decoded = DynamicImage::from_decoder(decoder).ok()?;
            (with_visible_pixels(decoded), None)
        }
    };
    let previews = previews(&decoded);
    let is_fine = |content: &Bytes| {
        let side = decoded.width().max(decoded.height());
        content.len() <= LARGEST && side <= LONGEST_SIDE
    };
    let encoded = match original.filter(|(content, _)| is_fine(content)) {
        Some((content, media_type)) => Encoded {
            content,
            media_type,
            size: (decoded.width(), decoded.height()),
        }
        .or_smaller(&decoded),
        None => encode(decoded)?,
    };
    let Encoded {
        content,
        media_type,
        size: (width, height),
    } = encoded;
    let image = Image {
        blob: blob_id(&content),
        media_type: media_type.into(),
        width,
        height,
        name,
        content: Some(content),
    };
    Some(Loaded { image, previews })
}

/// A small file can claim to be a huge image, and that mustn't take all of the memory.
fn fits_into_memory(decoder: &impl ImageDecoder) -> Option<()> {
    (decoder.total_bytes() <= MOST_MEMORY).then_some(())
}

/// For an image that was loaded before, and comes back with a draft.
pub fn previews_of(content: &[u8]) -> Option<Previews> {
    let decoded = image::load_from_memory(content).ok()?;
    Some(previews(&decoded))
}

fn known_type(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

/// Some programs leave the transparency at 0 without meaning it.
fn with_visible_pixels(decoded: DynamicImage) -> DynamicImage {
    if !decoded.color().has_alpha() {
        return decoded;
    }
    let mut pixels = decoded.into_rgba8();
    if pixels.pixels().all(|pixel| pixel.0[3] == 0) {
        for pixel in pixels.pixels_mut() {
            pixel.0[3] = 255;
        }
    }
    pixels.into()
}

fn previews(decoded: &DynamicImage) -> Previews {
    let (width, height) = LARGE;
    let large = if decoded.width() <= width && decoded.height() <= height {
        decoded.to_rgba8()
    } else {
        decoded.thumbnail(width, height).into_rgba8()
    };
    let (width, height) = SMALL;
    let small = DynamicImage::from(large.clone());
    let small = small.resize_to_fill(width, height, FilterType::Triangle);
    Previews {
        small: small.into_rgba8(),
        large,
    }
}

struct Encoded {
    content: Bytes,
    media_type: &'static str,
    size: (u32, u32),
}

impl Encoded {
    /// The same image as a JPEG, if this is a large file and that one is much smaller. It always loses a
    /// little, and nothing in it can move or be transparent.
    fn or_smaller(self, image: &DynamicImage) -> Self {
        let is_small = self.content.len() <= LARGE_FILE;
        if is_small || self.media_type == "image/gif" || is_transparent(image) {
            return self;
        }
        match jpeg(image) {
            Some(content) if content.len() <= self.content.len() / 4 * 3 => Self {
                content: content.into(),
                media_type: "image/jpeg",
                ..self
            },
            _ => self,
        }
    }
}

/// As a PNG if that's small enough, or else as a smaller image, or else as a JPEG.
fn encode(mut image: DynamicImage) -> Option<Encoded> {
    let done = |content: Vec<u8>, media_type, image: &DynamicImage| {
        (content.len() <= LARGEST).then(|| Encoded {
            content: content.into(),
            media_type,
            size: (image.width(), image.height()),
        })
    };
    let longest = |image: &DynamicImage| image.width().max(image.height());
    if longest(&image) <= LONGEST_SIDE
        && let Some(encoded) = done(png(&image)?, "image/png", &image)
    {
        return Some(encoded.or_smaller(&image));
    }
    if longest(&image) > USEFUL_SIDE {
        image = image.resize(USEFUL_SIDE, USEFUL_SIDE, FilterType::CatmullRom);
        if let Some(encoded) = done(png(&image)?, "image/png", &image) {
            return Some(encoded.or_smaller(&image));
        }
    }
    done(jpeg(&image)?, "image/jpeg", &image)
}

fn is_transparent(image: &DynamicImage) -> bool {
    let is_clear = |pixel: &image::Rgba<u8>| pixel.0[3] < u8::MAX;
    image.color().has_alpha() && image.to_rgba8().pixels().any(is_clear)
}

fn jpeg(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut content = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut content, QUALITY);
    on_white(image).write_with_encoder(encoder).ok()?;
    Some(content)
}

fn png(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut content = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut content, CompressionType::Default, PngFilter::Adaptive);
    // Eight bits for each colour are enough, and half the size.
    let (width, height) = (image.width(), image.height());
    let result = if image.color().has_alpha() {
        let pixels = image.to_rgba8();
        encoder.write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
    } else {
        let pixels = image.to_rgb8();
        encoder.write_image(&pixels, width, height, image::ExtendedColorType::Rgb8)
    };
    result.ok()?;
    Some(content)
}

/// A JPEG has no transparency.
fn on_white(image: &DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let pixels = image.to_rgba8();
    image::RgbImage::from_fn(pixels.width(), pixels.height(), |x, y| {
        let [red, green, blue, alpha] = pixels.get_pixel(x, y).0.map(u32::from);
        let mix = |color: u32| ((color * alpha + 255 * (255 - alpha)) / 255) as u8;
        image::Rgb([mix(red), mix(green), mix(blue)])
    })
}

fn blob_id(content: &[u8]) -> BlobId {
    let hash = Sha256::digest(content);
    BlobId(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Random;

    fn drawn(width: u32, height: u32) -> DynamicImage {
        let pixels = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x * 7) as u8, (y * 5) as u8, 90])
        });
        pixels.into()
    }

    /// Can't be compressed.
    fn noise(width: u32, height: u32) -> DynamicImage {
        let mut random = Random::new(5);
        let pixels = (0..width * height * 3).map(|_| random.below(256) as u8);
        let pixels = image::RgbImage::from_raw(width, height, pixels.collect());
        pixels.expect("there are enough pixels").into()
    }

    fn saved(image: &DynamicImage, format: ImageFormat) -> Bytes {
        let mut content = Cursor::new(Vec::new());
        image.write_to(&mut content, format).unwrap();
        content.into_inner().into()
    }

    #[test]
    fn what_models_can_read_stays_as_it_is() {
        for (format, media_type) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let content = saved(&drawn(30, 20), format);
            let loaded = load(Source::File(content.clone()), Some("a".into())).unwrap();
            let image = loaded.image;
            assert_eq!(image.media_type, media_type);
            assert_eq!(image.content, Some(content.clone()));
            assert_eq!((image.width, image.height), (30, 20));
            assert_eq!(image.name.as_deref(), Some("a"));
            assert_eq!(image.blob, blob_id(&content));
        }
    }

    #[test]
    fn an_id_is_the_hash_of_the_content() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(blob_id(b"abc").0, expected);
    }

    #[test]
    fn other_images_become_pngs() {
        for format in [ImageFormat::Bmp, ImageFormat::Tiff] {
            let content = saved(&drawn(30, 20), format);
            let image = load(Source::File(content), None).unwrap().image;
            assert_eq!(image.media_type, "image/png");
            let content = image.content.unwrap();
            let decoded = image::load_from_memory(&content).unwrap();
            assert_eq!(decoded.to_rgb8(), drawn(30, 20).to_rgb8());
        }
    }

    #[test]
    fn a_copied_bitmap_has_no_file_header() {
        let file = saved(&drawn(30, 20), ImageFormat::Bmp);
        let image = load(Source::Bitmap(file.slice(14..)), None).unwrap().image;
        let decoded = image::load_from_memory(&image.content.unwrap()).unwrap();
        assert_eq!(decoded.to_rgb8(), drawn(30, 20).to_rgb8());
    }

    #[test]
    fn other_programs_get_an_image_in_two_ways() {
        let photo = saved(&drawn(31, 20), ImageFormat::Jpeg);
        let pixels = image::load_from_memory(&photo).unwrap().to_rgb8();
        let copied = for_others(photo).unwrap();
        let png = image::load_from_memory(&copied.png).unwrap();
        assert_eq!(png.to_rgb8(), pixels);
        let read = |bitmap: Bytes| {
            let image = load(Source::Bitmap(bitmap), None).unwrap().image;
            image::load_from_memory(&image.content.unwrap()).unwrap()
        };
        assert_eq!(read(copied.bitmap).to_rgb8(), pixels);

        // What's transparent stays so where that's possible.
        let mut glass = RgbaImage::from_pixel(3, 3, image::Rgba([9, 8, 7, 0]));
        glass.put_pixel(0, 0, image::Rgba([200, 0, 0, 255]));
        let content = saved(&glass.into(), ImageFormat::Png);
        let copied = for_others(content.clone()).unwrap();
        assert_eq!(copied.png, content);
        let opaque = read(copied.bitmap).to_rgb8();
        assert_eq!(opaque.get_pixel(0, 0).0, [200, 0, 0]);
        assert_eq!(opaque.get_pixel(1, 1).0, [255, 255, 255]);
        assert!(for_others(Bytes::from_static(b"no image")).is_none());
    }

    #[test]
    fn a_bitmap_isnt_invisible() {
        let transparent = RgbaImage::from_pixel(3, 3, image::Rgba([9, 8, 7, 0]));
        let visible = with_visible_pixels(transparent.into()).into_rgba8();
        assert_eq!(visible.get_pixel(1, 1).0, [9, 8, 7, 255]);
        let mut partly = RgbaImage::from_pixel(3, 3, image::Rgba([9, 8, 7, 0]));
        partly.put_pixel(0, 0, image::Rgba([1, 1, 1, 99]));
        let same = with_visible_pixels(partly.clone().into()).into_rgba8();
        assert_eq!(same, partly);
    }

    #[test]
    fn images_get_small_enough_for_models() {
        // As a PNG, it still takes more than 3 MB when it's smaller.
        let content = saved(&noise(3_000, 1_500), ImageFormat::Bmp);
        let image = load(Source::File(content), None).unwrap().image;
        assert_eq!(image.media_type, "image/jpeg");
        assert_eq!((image.width, image.height), (2_048, 1_024));
        assert!(image.content.unwrap().len() <= LARGEST);

        // It's not large, but very long.
        let content = saved(&drawn(9_000, 10), ImageFormat::Png);
        let image = load(Source::File(content), None).unwrap().image;
        assert_eq!((image.width, image.height), (2_048, 2));
    }

    #[test]
    fn a_large_file_is_sent_in_its_smallest_form() {
        let large = noise(900, 700);
        let original = saved(&large, ImageFormat::Png);
        let image = load(Source::File(original.clone()), None).unwrap().image;
        let content = image.content.unwrap();
        assert_eq!(image.media_type, "image/jpeg");
        assert_eq!((image.width, image.height), (900, 700));
        assert_eq!(image.blob, blob_id(&content));
        assert!((LARGE_FILE..original.len()).contains(&content.len()));
        // It doesn't get any better by doing it again.
        let again = load(Source::File(content.clone()), None).unwrap().image;
        assert!(again.content == Some(content));

        // As a JPEG, one of them would look different, and the other one would be larger.
        let mut glass = large.to_rgba8();
        glass.put_pixel(0, 0, image::Rgba([0; 4]));
        let mut random = Random::new(6);
        let dots = image::RgbImage::from_fn(900, 900, |_, _| {
            image::Rgb([random.below(2) as u8 * 255; 3])
        });
        for image in [DynamicImage::from(glass), dots.into()] {
            let original = saved(&image, ImageFormat::Png);
            assert!((LARGE_FILE..LARGEST).contains(&original.len()));
            let image = load(Source::File(original.clone()), None).unwrap().image;
            assert!(image.content == Some(original), "{}", image.media_type);
        }
    }

    #[test]
    fn previews_have_the_right_size() {
        let content = saved(&drawn(4_000, 1_000), ImageFormat::Png);
        let first = load(Source::File(content.clone()), None).unwrap().previews;
        assert_eq!(first.small.dimensions(), SMALL);
        assert_eq!(first.large.dimensions(), (960, 240));
        let again = previews_of(&content).unwrap();
        assert_eq!(again.large, first.large);

        let tiny = previews(&drawn(5, 3));
        assert_eq!(tiny.small.dimensions(), SMALL);
        assert_eq!(tiny.large.dimensions(), (5, 3));
    }

    #[test]
    fn a_small_file_cant_take_all_of_the_memory() {
        let mut content = Vec::new();
        let encoder = PngEncoder::new(&mut content);
        let pixel = [0; 4];
        let format = image::ExtendedColorType::Rgba8;
        encoder.write_image(&pixel, 1, 1, format).unwrap();
        // The size is right behind the start of the file, with a checksum below it.
        content[16..20].copy_from_slice(&60_000_u32.to_be_bytes());
        content[20..24].copy_from_slice(&60_000_u32.to_be_bytes());
        let checksum = crc32(&content[12..29]);
        content[29..33].copy_from_slice(&checksum.to_be_bytes());
        let reader = ImageReader::with_format(Cursor::new(&content), ImageFormat::Png);
        assert!(reader.into_decoder().is_ok(), "it looks like an image");
        assert!(load(Source::File(content.into()), None).is_none());
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0, |sum, byte| {
            (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                sum >> 1 ^ if sum & 1 == 1 { 0xedb8_8320 } else { 0 }
            })
        })
    }

    #[test]
    fn what_isnt_an_image_is_noticed() {
        let png = saved(&drawn(30, 20), ImageFormat::Png);
        for content in [Bytes::new(), Bytes::from("text"), png.slice(..60)] {
            assert!(load(Source::File(content.clone()), None).is_none());
            assert!(load(Source::Bitmap(content), None).is_none());
        }
    }

    #[test]
    fn photos_are_turned_the_right_way_round() {
        // A JPEG that says that it has to be turned by 90 degrees.
        let jpeg = saved(&drawn(30, 20), ImageFormat::Jpeg);
        let exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut turned = jpeg[..2].to_vec();
        turned.extend([0xff, 0xe1, 0, exif.len() as u8 + 2]);
        turned.extend(exif);
        turned.extend(&jpeg[2..]);
        let image = load(Source::File(turned.into()), None).unwrap().image;
        assert_eq!((image.width, image.height), (20, 30));
        assert_eq!(image.media_type, "image/png");
    }
}
