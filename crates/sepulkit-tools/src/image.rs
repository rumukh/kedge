//! Makes images fit for every model, and small enough for a client that's far away.
//!
//! A server refuses a request with an image that's too large, and the image stays in the history.
//! So the session would be stuck for good. And all images of a conversation are in every request, so the
//! smaller they are, the more of them an agent can keep.

use std::{
    io::Cursor,
    sync::{Mutex, MutexGuard, PoisonError},
};

use image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits,
    codecs::{
        jpeg::JpegEncoder,
        png::{CompressionType, FilterType as PngFilter, PngEncoder},
    },
    imageops::FilterType,
    metadata::Orientation,
};
use memchr::memmem;

use crate::text;

/// The most pixels per side. Claude refuses larger ones when there are many images in a session,
/// and all models shrink them anyway.
const LARGEST_SIDE: u32 = 2000;

/// GitHub Copilot takes 3 MB per image for most models.
const LARGEST_FILE: usize = 3_000_000;

/// A larger file is also tried as a JPEG, and that counts if it's [worth it](is_worth_it). That makes a photo
/// or a drawn scene many times smaller. Text and plain areas hardly ever get this large as a PNG.
const LARGE_FILE: usize = 500_000;

/// With this, models read small text on a busy background nearly as well as in a PNG. With 85, which would
/// make it a third smaller, GPT-6 Luna misread twice as much.
const QUALITY: u8 = 90;

/// How much memory the pixels of an image may take. That's more than enough for a photo of 100
/// megapixels.
const MEMORY: u64 = 512 << 20;

/// If they take more than this, only one is decoded at a time.
const LARGE: u64 = 40 << 20;

pub struct Picture {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// What a model should know about it.
    pub note: String,
}

/// Whether a file starts like an image. SVG doesn't count, because that's text.
pub fn format(start: &[u8]) -> Option<ImageFormat> {
    let format = image::guess_format(start).ok()?;
    // Some kinds are recognised by letters that a text can start with, too, such as `BM`.
    let is_certain = matches!(format, ImageFormat::Png | ImageFormat::Jpeg);
    (is_certain || text::is_binary(start)).then_some(format)
}

/// How wide and how high an image is when it's the right way up. Only its first bytes count, so the
/// rest of it can still be damaged.
pub fn size(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = ImageReader::with_format(Cursor::new(bytes), format(bytes)?);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    let is_on_its_side = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH)
    );
    Some(match is_on_its_side {
        true => (height, width),
        false => (width, height),
    })
}

/// Whether an image has to get smaller before a model gets it.
pub fn is_too_large(bytes: &[u8]) -> bool {
    let is_large = |(width, height): (u32, u32)| width.max(height) > LARGEST_SIDE;
    bytes.len() > LARGEST_FILE || size(bytes).is_some_and(is_large)
}

/// Whether nothing is missing at the end. Decoders can be more tolerant than a model's server.
fn is_complete(bytes: &[u8], format: ImageFormat) -> bool {
    match format {
        // A checksum comes after it.
        ImageFormat::Png => memmem::rfind(bytes, b"IEND").is_some_and(|at| at + 8 <= bytes.len()),
        ImageFormat::Jpeg => memmem::rfind(bytes, b"\xff\xd9").is_some_and(|end| {
            // A preview inside of the image has an end of its own.
            memmem::rfind(bytes, b"\xff\xda").is_none_or(|start| start < end)
        }),
        ImageFormat::WebP => bytes
            .get(4..8)
            .and_then(|length| length.try_into().ok())
            .is_some_and(|length| u32::from_le_bytes(length) as usize + 8 <= bytes.len()),
        _ => false,
    }
}

/// An agent can look at many images at once, and each of them only needs a small file to be as large
/// as it may be. Together, they would take all memory that there is.
fn wait_for_turn(needed: u64) -> Option<MutexGuard<'static, ()>> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    (needed > LARGE).then(|| ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner))
}

pub fn prepare(bytes: Vec<u8>, format: ImageFormat) -> Result<Picture, String> {
    let media_type = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        // Not all models take this one, so it's always converted.
        ImageFormat::Gif => "image/gif",
        other => {
            return Err(format!(
                "this is an image, but models can't see {other:?} files. Convert it to PNG first"
            ));
        }
    };
    let problem = |problem| format!("the image is damaged: {problem}");
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(problem)?;
    let (width, height) = decoder.dimensions();
    // The limit from above only covers what the decoder needs for itself. A tiny file can claim to
    // have any number of pixels, and running out of memory would end the whole process.
    // Shrinking it takes some more: first only the height, with 16 bytes per pixel.
    let longest = width.max(height).max(LARGEST_SIDE);
    let new_height = (u64::from(height) * u64::from(LARGEST_SIDE) / u64::from(longest)).max(1);
    if decoder.total_bytes() > MEMORY || u64::from(width) * new_height * 16 > MEMORY {
        return Err(format!("it's too large: {width} x {height} pixels"));
    }
    let note = |width, height| format!("Image, {width} x {height} pixels");
    let fits = width <= LARGEST_SIDE && height <= LARGEST_SIDE && bytes.len() <= LARGEST_FILE;
    let orientation = decoder.orientation().map_err(problem)?;
    let _turn = wait_for_turn(decoder.total_bytes());
    // Also if it stays as it is: that's how to find out whether it's damaged.
    let mut image = DynamicImage::from_decoder(decoder).map_err(problem)?;
    let is_fine = fits && format != ImageFormat::Gif && is_complete(&bytes, format);
    if is_fine && bytes.len() <= LARGE_FILE {
        return Ok(Picture {
            bytes,
            media_type,
            note: note(width, height),
        });
    }

    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    let mut original = is_fine.then_some((bytes, media_type));
    let mut side = LARGEST_SIDE;
    loop {
        if image.width().max(image.height()) > side {
            image = image.resize(side, side, FilterType::Lanczos3);
        }
        let encoded = encode(&image, format, original.take());
        let (bytes, media_type) = encoded.map_err(problem)?;
        if bytes.len() <= LARGEST_FILE {
            let (new_width, new_height) = (image.width(), image.height());
            let note = match fits {
                true => note(width, height),
                false => format!(
                    "{}, reduced to {new_width} x {new_height}",
                    note(width, height)
                ),
            };
            return Ok(Picture {
                bytes,
                media_type,
                note,
            });
        }
        side = side / 4 * 3;
    }
}

/// An image for a screen.
#[derive(Debug)]
pub struct Smaller {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// How large the original is.
    pub size: (u32, u32),
}

/// The same limit as in the desktop app, so that both show the same images. It's enough for a photo
/// with 50 million pixels.
const MEMORY_FOR_SCREEN: u64 = 200 << 20;

/// Makes an image so small that it fits into `most`. The result is always a PNG, a JPEG or a WebP,
/// because every client can show those. If the image is one of them and fits already, it stays as it
/// is. The error is for the user.
pub fn shrink(bytes: Vec<u8>, most: (u32, u32)) -> Result<Smaller, &'static str> {
    const UNKNOWN: &str = "Sepulkit can't show this kind of picture.";
    const DAMAGED: &str = "This picture is damaged.";

    let most = (most.0.max(1), most.1.max(1));
    let format = format(&bytes).ok_or(UNKNOWN)?;
    let media_type = match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Gif => None,
        _ => return Err(UNKNOWN),
    };
    let size = size(&bytes).ok_or(DAMAGED)?;
    if let Some(media_type) = media_type
        && size.0 <= most.0
        && size.1 <= most.1
    {
        return Ok(Smaller {
            bytes,
            media_type,
            size,
        });
    }
    let reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut decoder = reader.into_decoder().map_err(|_| DAMAGED)?;
    let needed = decoder.total_bytes();
    if needed > MEMORY_FOR_SCREEN {
        return Err("This picture is too large.");
    }
    let _turn = wait_for_turn(needed);
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| DAMAGED)?;
    image.apply_orientation(orientation);
    let (bytes, media_type) = encode_small(&fit(image, most)).map_err(|_| DAMAGED)?;
    Ok(Smaller {
        bytes,
        media_type,
        size,
    })
}

/// Keeps the proportions, and never makes an image larger.
fn fit(image: DynamicImage, most: (u32, u32)) -> DynamicImage {
    let (width, height) = (image.width(), image.height());
    let share = |most: u32, side: u32| f64::from(most) / f64::from(side.max(1));
    let factor = share(most.0, width).min(share(most.1, height));
    if factor >= 1.0 {
        return image;
    }
    let side = |side: u32| ((f64::from(side) * factor).round() as u32).max(1);
    let (new_width, new_height) = (side(width), side(height));
    // This one takes next to no memory, but it isn't as good. So the last step is another one.
    let image = match factor < 0.25 {
        true => image.thumbnail_exact((new_width * 2).min(width), (new_height * 2).min(height)),
        false => image,
    };
    image.resize_exact(new_width, new_height, FilterType::Triangle)
}

/// A JPEG is the smallest, but nothing in it can be transparent.
fn encode_small(image: &DynamicImage) -> Result<(Vec<u8>, &'static str), ImageError> {
    let mut bytes = Vec::new();
    if is_transparent(image) {
        let image = image.to_rgba8();
        image.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
        return Ok((bytes, "image/png"));
    }
    let encoder = JpegEncoder::new_with_quality(&mut bytes, 85);
    image.to_rgb8().write_with_encoder(encoder)?;
    Ok((bytes, "image/jpeg"))
}

fn is_transparent(image: &DynamicImage) -> bool {
    let is_clear = |pixel: &image::Rgba<u8>| pixel.0[3] < u8::MAX;
    image.color().has_alpha() && image.to_rgba8().pixels().any(is_clear)
}

/// Whether so many bytes less are worth a JPEG, which always loses a little. So an image that is one already,
/// for example because the agent looks at it again, stays as it is.
fn is_worth_it(jpeg: usize, original: usize) -> bool {
    jpeg <= original / 4 * 3
}

/// Screenshots stay sharp, photos stay small. If the image has just been read, `original` is its file, and
/// the result is never larger than that.
fn encode(
    image: &DynamicImage,
    from: ImageFormat,
    original: Option<(Vec<u8>, &'static str)>,
) -> Result<(Vec<u8>, &'static str), ImageError> {
    let mut sharp = match original {
        // A photo only gets larger as a PNG.
        None if from == ImageFormat::Jpeg => None,
        None => {
            let mut png = Vec::new();
            // Without a filter, text gets a lot smaller. Where it doesn't help, a JPEG does.
            let (compression, filter) = (CompressionType::Default, PngFilter::NoFilter);
            let encoder = PngEncoder::new_with_quality(&mut png, compression, filter);
            image.write_with_encoder(encoder)?;
            Some((png, "image/png"))
        }
        original => original,
    };
    let is_enough = |(bytes, _): &(Vec<u8>, _)| {
        bytes.len() <= LARGE_FILE || bytes.len() <= LARGEST_FILE && is_transparent(image)
    };
    if let Some(sharp) = sharp.take_if(|it| is_enough(it)) {
        return Ok(sharp);
    }
    let mut jpeg = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut jpeg, QUALITY);
    image.to_rgb8().write_with_encoder(encoder)?;
    let is_better = |(bytes, _): &(Vec<u8>, _)| {
        bytes.len() <= LARGEST_FILE && !is_worth_it(jpeg.len(), bytes.len())
    };
    let sharp = sharp.filter(is_better);
    Ok(sharp.unwrap_or((jpeg, "image/jpeg")))
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Duration};

    use image::RgbImage;

    use super::*;

    fn picture(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([x as u8, y as u8, ((x / 7) ^ y) as u8])
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    #[test]
    fn small_images_stay_as_they_are() {
        for format_ in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let bytes = picture(20, 10, format_);
            assert_eq!(format(&bytes), Some(format_));
            let result = prepare(bytes.clone(), format_).unwrap();
            assert_eq!(result.bytes, bytes);
            assert_eq!(result.note, "Image, 20 x 10 pixels");
        }
    }

    #[test]
    fn large_ones_shrink_and_rare_ones_are_converted() {
        let result = prepare(picture(2500, 100, ImageFormat::Png), ImageFormat::Png).unwrap();
        assert_eq!(result.media_type, "image/png");
        assert_eq!(
            result.note,
            "Image, 2500 x 100 pixels, reduced to 2000 x 80"
        );
        let shrunk = image::load_from_memory(&result.bytes).unwrap();
        assert_eq!((shrunk.width(), shrunk.height()), (2000, 80));

        let result = prepare(picture(20, 10, ImageFormat::Gif), ImageFormat::Gif).unwrap();
        assert_eq!(format(&result.bytes), Some(ImageFormat::Png));
        assert_eq!(result.media_type, "image/png");
        assert_eq!(result.note, "Image, 20 x 10 pixels");
    }

    #[test]
    fn large_images_wait_for_each_other() {
        // All of it is black, so the file is small.
        let mut large = Vec::new();
        let mut file = Cursor::new(&mut large);
        let black = RgbImage::new(4_000, 4_000);
        black.write_to(&mut file, ImageFormat::Png).unwrap();
        let large = &large;
        assert!(large.len() < 1_000_000);
        let turn = wait_for_turn(u64::MAX);
        assert!(prepare(picture(300, 200, ImageFormat::Png), ImageFormat::Png).is_ok());
        thread::scope(|scope| {
            let all = [
                scope.spawn(|| prepare(large.clone(), ImageFormat::Png).is_ok()),
                scope.spawn(|| shrink(large.clone(), (30, 30)).is_ok()),
            ];
            thread::sleep(Duration::from_millis(500));
            assert!(all.iter().all(|it| !it.is_finished()));
            drop(turn);
            assert!(all.into_iter().all(|it| it.join().unwrap()));
        });
    }

    /// Every client can show these, and none of them gets more pixels than it can use.
    #[test]
    fn a_client_gets_an_image_in_its_size() {
        use ImageFormat::{Gif, Jpeg, Png, WebP};
        for (from, most, expected, new_size) in [
            // It fits, so it's the original.
            (Png, (300, 200), "image/png", (300, 200)),
            (Jpeg, (999, 999), "image/jpeg", (300, 200)),
            (WebP, (300, 999), "image/webp", (300, 200)),
            (Png, (150, 999), "image/jpeg", (150, 100)),
            (WebP, (999, 50), "image/jpeg", (75, 50)),
            (Jpeg, (30, 30), "image/jpeg", (30, 20)),
            (Gif, (999, 999), "image/jpeg", (300, 200)),
            (Gif, (0, 0), "image/jpeg", (1, 1)),
        ] {
            let original = picture(300, 200, from);
            let smaller = shrink(original.clone(), most).unwrap();
            assert_eq!(smaller.size, (300, 200));
            assert_eq!(smaller.media_type, expected, "{from:?} in {most:?}");
            assert_eq!(size(&smaller.bytes), Some(new_size), "{from:?} in {most:?}");
            let is_same = new_size == (300, 200) && from != Gif;
            assert_eq!(smaller.bytes == original, is_same, "{from:?} in {most:?}");
        }

        // What's transparent stays like that.
        let clear = image::RgbaImage::from_fn(300, 200, |x, _| image::Rgba([9, 9, 9, x as u8]));
        let mut bytes = Vec::new();
        let mut file = Cursor::new(&mut bytes);
        clear.write_to(&mut file, Png).unwrap();
        assert_eq!(shrink(bytes, (30, 30)).unwrap().media_type, "image/png");

        for (bytes, expected) in [
            (
                b"<svg/>".to_vec(),
                "Sepulkit can't show this kind of picture.",
            ),
            (
                b"BM\0\0\0\0".to_vec(),
                "Sepulkit can't show this kind of picture.",
            ),
            (b"\x89PNG\r\n\x1a\n".to_vec(), "This picture is damaged."),
            (
                picture(300, 200, Png)[..500].to_vec(),
                "This picture is damaged.",
            ),
        ] {
            assert_eq!(shrink(bytes, (30, 30)).unwrap_err(), expected);
        }
    }

    /// The camera was held upright, and only a note in the file says so.
    #[test]
    fn a_photo_is_the_right_way_up() {
        let mut photo = Vec::new();
        let mut encoder = JpegEncoder::new(&mut photo);
        // An EXIF note with nothing but the orientation 6: turn it by 90 degrees.
        let note = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
        image::ImageEncoder::set_exif_metadata(&mut encoder, note).unwrap();
        encoder.encode_image(&RgbImage::new(300, 200)).unwrap();
        let smaller = shrink(photo, (100, 100)).unwrap();
        assert_eq!(smaller.size, (200, 300));
        assert_eq!(size(&smaller.bytes), Some((67, 100)));
    }

    #[test]
    fn a_large_file_shrinks_until_it_fits() {
        // Noise can't be compressed.
        let mut state = 1u32;
        let image = RgbImage::from_fn(1010, 1000, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgb(state.to_be_bytes()[..3].try_into().unwrap())
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        assert!(bytes.len() > LARGEST_FILE);
        let result = prepare(bytes, ImageFormat::Png).unwrap();
        assert!((LARGE_FILE..=LARGEST_FILE).contains(&result.bytes.len()));
        assert_eq!(result.media_type, "image/jpeg");

        // The agent can save that and look at it again. Then it doesn't get any worse.
        let again = prepare(result.bytes.clone(), ImageFormat::Jpeg).unwrap();
        assert!(again.bytes == result.bytes);
    }

    /// All images of a conversation are in every request.
    #[test]
    fn a_large_file_is_sent_in_its_smallest_form() {
        // Like a drawn scene: soft colours with a little noise.
        let mut state = 1u32;
        let mut noise = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        let scene = RgbImage::from_fn(800, 600, |x, y| {
            image::Rgb([x / 4, y / 3, (x + y) / 6].map(|color| color as u8 / 2 + noise() % 12))
        });
        let as_png = |image: DynamicImage| {
            let mut bytes = Vec::new();
            let mut file = Cursor::new(&mut bytes);
            image.write_to(&mut file, ImageFormat::Png).unwrap();
            bytes
        };
        let png = as_png(scene.clone().into());
        assert!(png.len() > LARGE_FILE);
        let result = prepare(png.clone(), ImageFormat::Png).unwrap();
        assert_eq!(result.media_type, "image/jpeg");
        assert!(result.bytes.len() < png.len() / 4, "{}", result.bytes.len());
        assert_eq!(size(&result.bytes), Some((800, 600)));
        assert_eq!(result.note, "Image, 800 x 600 pixels");

        // It's a photo already, but it has more than anybody can see.
        let mut photo = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut photo, 100);
        scene.write_with_encoder(encoder).unwrap();
        assert!(photo.len() > LARGE_FILE);
        let result = prepare(photo.clone(), ImageFormat::Jpeg).unwrap();
        assert!(result.bytes.len() < photo.len() / 2);

        // As a JPEG, this would be larger, and that one would be black where nothing is.
        let dots = RgbImage::from_fn(900, 900, |_, _| image::Rgb([noise() / 128 * 255; 3]));
        let clear = image::RgbaImage::from_fn(600, 400, |x, _| {
            image::Rgba([noise(), noise(), noise(), x as u8])
        });
        for image in [DynamicImage::from(dots), clear.into()] {
            let png = as_png(image);
            let sizes = LARGE_FILE..LARGEST_FILE;
            assert!(sizes.contains(&png.len()), "{}", png.len());
            let result = prepare(png.clone(), ImageFormat::Png).unwrap();
            assert_eq!(result.media_type, "image/png");
            assert!(result.bytes == png, "it stays as it is");
        }
    }

    #[test]
    fn what_isnt_an_image_doesnt_get_into_the_history() {
        assert!(prepare(b"BM\0\0".to_vec(), ImageFormat::Bmp).is_err());
        assert_eq!(format(b"BM\0\0\0\0"), Some(ImageFormat::Bmp));
        for text in ["<svg xmlns=", "BM25 is a ranking", "P2P\n", "GIF89a is old"] {
            assert_eq!(format(text.as_bytes()), None, "{text}");
        }

        // Whatever is missing: either that's an error, or the image is made anew.
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let whole = picture(300, 200, format);
            for part in [30, whole.len() / 2, whole.len() - 13, whole.len() - 1] {
                let damaged = whole[..part].to_vec();
                if let Ok(result) = prepare(damaged.clone(), format) {
                    assert_ne!(result.bytes, damaged, "{format:?}, {part} bytes");
                    image::load_from_memory(&result.bytes).unwrap();
                }
            }
        }
    }

    #[test]
    fn a_tiny_file_cant_take_all_memory() {
        // Lots of pixels, and nothing else. The checksums are right. The second one would only take
        // too much to make it smaller.
        for [width, height] in [[1_000_000u32, 1_000_000], [100_000_000, 1]] {
            let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
            header.extend(b"\x08\0\0\0\0");
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            for (kind, content) in [
                (b"IHDR", &header[..]),
                (b"IDAT", &b"\x78\x9c\x03\0\0\0\0\x01"[..]),
                (b"IEND", b""),
            ] {
                let mut checksum = !0u32;
                for byte in kind.iter().chain(content) {
                    checksum ^= u32::from(*byte);
                    for _ in 0..8 {
                        checksum = (checksum >> 1) ^ (0xedb8_8320 * (checksum & 1));
                    }
                }
                bytes.extend((content.len() as u32).to_be_bytes());
                bytes.extend(kind);
                bytes.extend(content);
                bytes.extend((!checksum).to_be_bytes());
            }
            assert!(shrink(bytes.clone(), (100, 100)).is_err());
            let problem = prepare(bytes, ImageFormat::Png).err().unwrap();
            let expected = format!("too large: {width} x {height}");
            assert!(problem.contains(&expected), "{problem}");
        }
    }
}
