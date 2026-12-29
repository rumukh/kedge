//! From the content of an image to its pixels. It can come from anywhere, so nothing in here trusts
//! it: it can be damaged, claim to be huge, or be something else than an image.

#[cfg(feature = "view")]
use std::sync::Arc;
use std::{
    io::Cursor,
    sync::{Mutex, PoisonError},
};

#[cfg(feature = "view")]
use gpui_kit::RenderImage;
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType,
    metadata::Orientation,
};
#[cfg(feature = "view")]
use image::{Frame, RgbaImage};

/// A small file can claim to be a huge picture, and that mustn't take all of the memory. This is
/// enough for a photo with 50 million pixels.
const MOST_MEMORY: u64 = 200 * 1024 * 1024;

/// Several images are decoded at the same time, but not if they need more memory than this.
const LARGE: u64 = 40 * 1024 * 1024;

const DAMAGED: &str = "This picture is damaged.";

/// The pixels of an image as it should be seen. The error is for the user.
pub fn decode(content: &[u8]) -> Result<DynamicImage, &'static str> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let format = image::guess_format(content).map_err(|_| UNKNOWN)?;
    let is_known = matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    );
    if !is_known {
        return Err(UNKNOWN);
    }
    let reader = ImageReader::with_format(Cursor::new(content), format);
    let mut decoder = reader.into_decoder().map_err(|_| DAMAGED)?;
    let needed = decoder.total_bytes();
    if needed > MOST_MEMORY {
        return Err("This picture is too large.");
    }
    let _alone =
        (needed > LARGE).then(|| ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner));
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(|_| DAMAGED)?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

const UNKNOWN: &str = "Kedge can't show this kind of picture.";

/// Makes an image smaller. It never gets larger.
pub fn shrink(image: DynamicImage, width: u32, height: u32) -> DynamicImage {
    let (width, height) = (width.max(1), height.max(1));
    if width >= image.width() || height >= image.height() {
        return image;
    }
    // Looking at every pixel is only worth it for the last step.
    let image = match image.width() / width.max(1) >= 4 && image.height() / height.max(1) >= 4 {
        true => image.thumbnail_exact(width * 2, height * 2),
        false => image,
    };
    image.resize_exact(width, height, FilterType::Triangle)
}

/// What an image needs behind it, because parts of it are transparent and the rest would hardly be
/// visible otherwise.
#[cfg(feature = "view")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behind {
    Light,
    Dark,
}

/// `None` if it can be seen on everything.
#[cfg(feature = "view")]
pub fn behind(pixels: &RgbaImage) -> Option<Behind> {
    /// Up to here, it's dark, and from there on, it's light.
    const DARK: u64 = 90;
    const LIGHT: u64 = 165;
    /// The rounded corners of a window are fewer than this. One in so many.
    const FEW: u64 = 50;
    let (mut clear, mut visible, mut light) = (0, 0, 0);
    for pixel in pixels.pixels() {
        let [red, green, blue, alpha] = pixel.0.map(u64::from);
        clear += u64::from(alpha < 128);
        visible += alpha;
        // Eyes see green best.
        light += alpha * (2 * red + 7 * green + blue) / 10;
    }
    let count = u64::from(pixels.width()) * u64::from(pixels.height());
    match light / visible.max(1) {
        _ if clear * FEW < count => None,
        ..=DARK => Some(Behind::Light),
        LIGHT.. => Some(Behind::Dark),
        _ => None,
    }
}

/// Pixels in the way in which GPUI wants them: blue first.
#[cfg(feature = "view")]
pub fn for_screen(mut pixels: RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Black writing on nothing can't be read in a dark window, and white writing not in a light one.
    #[cfg(feature = "view")]
    #[test]
    fn everything_that_is_drawn_can_be_seen() {
        let drawn = |ink: [u8; 4], share: u32| {
            let pixels = RgbaImage::from_fn(100, 100, |x, _| {
                image::Rgba(if x < share { ink } else { [0; 4] })
            });
            behind(&pixels)
        };
        assert_eq!(drawn([10, 10, 30, 255], 30), Some(Behind::Light));
        assert_eq!(drawn([240, 255, 240, 200], 30), Some(Behind::Dark));
        assert_eq!(drawn([20, 180, 60, 255], 30), None);
        // Nothing is behind an ordinary image, also if its corners are round.
        assert_eq!(drawn([0, 0, 0, 255], 99), None);
        assert_eq!(drawn([0, 0, 0, 255], 100), None);
        assert_eq!(behind(&RgbaImage::new(4, 4)), Some(Behind::Light));
    }

    #[test]
    fn an_image_only_gets_smaller() {
        let image = DynamicImage::new_rgb8(400, 200);
        for (wanted, expected) in [
            ((100, 50), (100, 50)),
            ((399, 199), (399, 199)),
            ((10, 5), (10, 5)),
            ((400, 200), (400, 200)),
            ((800, 400), (400, 200)),
            ((3, 0), (3, 1)),
        ] {
            let shrunk = shrink(image.clone(), wanted.0, wanted.1);
            assert_eq!((shrunk.width(), shrunk.height()), expected, "{wanted:?}");
        }
    }
}

#[cfg(test)]
pub mod samples {
    use base64::{Engine, prelude::BASE64_STANDARD};
    use image::RgbImage;

    use super::*;

    /// The content of an image with some colours, in Base64.
    pub fn encoded(width: u32, height: u32, format: ImageFormat) -> String {
        let pixels = RgbImage::from_fn(width, height, |x, _| image::Rgb([x as u8, 0, 200]));
        let mut content = Cursor::new(Vec::new());
        pixels.write_to(&mut content, format).unwrap();
        BASE64_STANDARD.encode(content.into_inner())
    }

    /// The head of a PNG that claims to have so many pixels on each side.
    pub fn claims_to_be_huge(side: u32) -> String {
        let small = encoded(2, 2, ImageFormat::Png);
        let mut content = BASE64_STANDARD.decode(small).unwrap();
        let side = side.to_be_bytes();
        content[16..20].copy_from_slice(&side);
        content[20..24].copy_from_slice(&side);
        let sum = checksum(&content[12..29]);
        content[29..33].copy_from_slice(&sum.to_be_bytes());
        BASE64_STANDARD.encode(content)
    }

    /// The one that PNG has for each of its parts.
    fn checksum(bytes: &[u8]) -> u32 {
        let step = |sum: u32, byte: &u8| {
            (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                let is_odd = sum & 1 == 1;
                (sum >> 1) ^ if is_odd { 0xEDB8_8320 } else { 0 }
            })
        };
        !bytes.iter().fold(!0, step)
    }
}
