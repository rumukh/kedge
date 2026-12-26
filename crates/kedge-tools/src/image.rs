//! Makes images fit for every model.
//!
//! A server refuses a request with an image that's too large, and the image stays in the history.
//! So the session would be stuck for good.

use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder,
    imageops::FilterType,
};

/// The most pixels per side. Claude refuses larger ones when there are many images in a session,
/// and all models shrink them anyway.
const LARGEST_SIDE: u32 = 2000;

/// GitHub Copilot takes 3 MB per image for most models.
const LARGEST_FILE: usize = 3_000_000;

/// More than enough for a photo of 100 megapixels.
const MEMORY: u64 = 512 << 20;

pub struct Picture {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// What a model should know about it.
    pub note: String,
}

/// Whether a file starts like an image. SVG doesn't count, because that's text.
pub fn format(start: &[u8]) -> Option<ImageFormat> {
    image::guess_format(start).ok()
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
    let note = format!("Image, {width} x {height} pixels");
    let fits = width <= LARGEST_SIDE && height <= LARGEST_SIDE && bytes.len() <= LARGEST_FILE;
    if fits && format != ImageFormat::Gif {
        drop(decoder);
        return Ok(Picture {
            bytes,
            media_type,
            note,
        });
    }

    let orientation = decoder.orientation().map_err(problem)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(problem)?;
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
        let mut damaged = picture(3000, 10, ImageFormat::Png);
        damaged.truncate(100);
        assert!(prepare(damaged, ImageFormat::Png).is_err());
        assert!(prepare(b"BM".to_vec(), ImageFormat::Bmp).is_err());
        assert_eq!(format(b"<svg xmlns="), None);
    }
}
