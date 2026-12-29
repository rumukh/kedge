//! Makes images fit for every model.
//!
//! A server refuses a request with an image that's too large, and the image stays in the history.
//! So the session would be stuck for good.

use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder,
    imageops::FilterType, metadata::Orientation,
};
use memchr::memmem;

use crate::text;

/// The most pixels per side. Claude refuses larger ones when there are many images in a session,
/// and all models shrink them anyway.
const LARGEST_SIDE: u32 = 2000;

/// GitHub Copilot takes 3 MB per image for most models.
const LARGEST_FILE: usize = 3_000_000;

/// How much memory the pixels of an image may take. That's more than enough for a photo of 100
/// megapixels.
const MEMORY: u64 = 512 << 20;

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
    let note = format!("Image, {width} x {height} pixels");
    let fits = width <= LARGEST_SIDE && height <= LARGEST_SIDE && bytes.len() <= LARGEST_FILE;
    let orientation = decoder.orientation().map_err(problem)?;
    // Also if it stays as it is: that's how to find out whether it's damaged.
    let mut image = DynamicImage::from_decoder(decoder).map_err(problem)?;
    if fits && format != ImageFormat::Gif && is_complete(&bytes, format) {
        return Ok(Picture {
            bytes,
            media_type,
            note,
        });
    }

    image.apply_orientation(orientation);
    let mut side = LARGEST_SIDE;
    loop {
        if image.width().max(image.height()) > side {
            image = image.resize(side, side, FilterType::Lanczos3);
        }
        let (bytes, media_type) = encode(&image, format).map_err(problem)?;
        if bytes.len() <= LARGEST_FILE {
            let (new_width, new_height) = (image.width(), image.height());
            let note = if fits {
                note
            } else {
                format!("{note}, reduced to {new_width} x {new_height}")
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

/// Screenshots stay sharp, photos stay small.
fn encode(
    image: &DynamicImage,
    from: ImageFormat,
) -> Result<(Vec<u8>, &'static str), image::ImageError> {
    let mut bytes = Vec::new();
    if from != ImageFormat::Jpeg {
        image.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
        if bytes.len() <= LARGEST_FILE {
            return Ok((bytes, "image/png"));
        }
        bytes.clear();
    }
    let encoder = JpegEncoder::new_with_quality(&mut bytes, 85);
    image.to_rgb8().write_with_encoder(encoder)?;
    Ok((bytes, "image/jpeg"))
}

#[cfg(test)]
mod tests {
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
        assert!(result.bytes.len() <= LARGEST_FILE);
        assert_eq!(result.media_type, "image/jpeg");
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
            let problem = prepare(bytes, ImageFormat::Png).err().unwrap();
            let expected = format!("too large: {width} x {height}");
            assert!(problem.contains(&expected), "{problem}");
        }
    }
}
