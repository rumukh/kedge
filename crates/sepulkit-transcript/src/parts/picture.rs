//! Pictures of extensions, decoded and as large as they're shown.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use base64::{Engine, prelude::BASE64_STANDARD};
#[cfg(feature = "view")]
use gpui_kit::RenderImage;

use crate::pixels;

/// No picture is shown larger than this, in pixels.
const LARGEST: f32 = 2_000.0;

/// Some screens have two pixels where others have one.
#[cfg(feature = "view")]
const DENSITY: f32 = 2.0;

pub struct Picture {
    /// How large it is if there's enough space.
    pub width: f32,
    pub height: f32,
    #[cfg(feature = "view")]
    pub image: Arc<RenderImage>,
    /// The file that it was made from, for whoever draws it in another way.
    #[cfg(feature = "files")]
    pub content: Vec<u8>,
    /// How many bytes its pixels need.
    memory: usize,
    /// What it was made from.
    source: u64,
}

/// Its pixels are the same if they were made from the same.
impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture({} x {})", self.width, self.height)
    }
}

/// The pictures of a panel. What was there before doesn't have to be decoded again.
#[derive(Clone, Debug, Default)]
pub struct Pictures {
    known: HashMap<u64, Arc<Picture>>,
}

impl Pictures {
    /// Gets a picture from here, from an older state, or from its data in Base64. The error is for
    /// the user.
    pub fn get(
        &mut self,
        data: &str,
        width: Option<f64>,
        old: Option<&Self>,
    ) -> Result<Arc<Picture>, &'static str> {
        let mut hasher = DefaultHasher::new();
        (data, width.map(f64::to_bits)).hash(&mut hasher);
        let source = hasher.finish();
        let known = self.known.get(&source);
        let known = known.or_else(|| old?.known.get(&source)).cloned();
        let picture = match known {
            Some(picture) => picture,
            None => Arc::new(Picture::new(data, width, source)?),
        };
        self.known.insert(source, picture.clone());
        Ok(picture)
    }

    /// How many bytes their pixels need.
    pub fn memory(&self) -> usize {
        self.known.values().map(|picture| picture.memory).sum()
    }
}

impl Picture {
    /// What tells it apart from others.
    pub fn source(&self) -> u64 {
        self.source
    }

    fn new(data: &str, width: Option<f64>, source: u64) -> Result<Self, &'static str> {
        let content = BASE64_STANDARD
            .decode(data.trim())
            .map_err(|_| "This picture is damaged.")?;
        #[cfg_attr(not(feature = "view"), expect(unused_mut))]
        let mut decoded = pixels::decode(&content)?;

        let real = (decoded.width() as f32, decoded.height() as f32);
        let wanted = width.map_or(real.0, |width| width as f32);
        let factor = (wanted.clamp(1.0, LARGEST) / real.0).min(LARGEST / real.1);
        let (width, height) = ((real.0 * factor).max(1.0), (real.1 * factor).max(1.0));
        #[cfg(feature = "view")]
        {
            // The graphics card shouldn't get more than anybody can see.
            let dense = (width * DENSITY, height * DENSITY);
            if dense.0 < real.0 {
                decoded = pixels::shrink(decoded, dense.0.ceil() as u32, dense.1.ceil() as u32);
            }
            let pixels = decoded.into_rgba8();
            Ok(Self {
                width,
                height,
                memory: pixels.len(),
                image: pixels::for_screen(pixels),
                #[cfg(feature = "files")]
                content,
                source,
            })
        }
        #[cfg(not(feature = "view"))]
        Ok(Self {
            width,
            height,
            memory: content.len(),
            #[cfg(feature = "files")]
            content,
            source,
        })
    }
}

#[cfg(all(test, feature = "view"))]
mod tests {
    use image::ImageFormat;

    use super::*;
    use crate::pixels::samples::{claims_to_be_huge, encoded};

    /// How large it is, and how many pixels there are from left to right.
    fn size(picture: &Picture) -> (f32, f32, u32) {
        let pixels = picture.memory as f32 / 4.0;
        let dense = (pixels * picture.width / picture.height).sqrt();
        (picture.width, picture.height, dense.round() as u32)
    }

    #[test]
    fn a_picture_is_as_large_as_its_author_wants() {
        let mut pictures = Pictures::default();
        let mut get = |data: &str, width| pictures.get(data, width, None);
        let png = encoded(400, 200, ImageFormat::Png);
        assert_eq!(size(&get(&png, None).unwrap()), (400.0, 200.0, 400));
        // Nobody could see all pixels of this one.
        assert_eq!(size(&get(&png, Some(100.0)).unwrap()), (100.0, 50.0, 200));
        assert_eq!(size(&get(&png, Some(800.0)).unwrap()), (800.0, 400.0, 400));
        assert_eq!(get(&png, Some(-5.0)).unwrap().width, 1.0);
        assert_eq!(get(&png, Some(1e300)).unwrap().width, LARGEST);
        for format in [ImageFormat::Jpeg, ImageFormat::Gif, ImageFormat::WebP] {
            assert!(get(&encoded(20, 10, format), None).is_ok(), "{format:?}");
        }
    }

    #[test]
    fn nothing_that_an_extension_sends_does_any_harm() {
        let mut pictures = Pictures::default();
        for data in ["", "no Base64!", "aGVsbG8="] {
            assert!(pictures.get(data, None, None).is_err(), "{data}");
        }
        let huge = claims_to_be_huge(100_000);
        let problem = pictures.get(&huge, None, None).unwrap_err();
        assert_eq!(problem, "This picture is too large.");
    }

    #[test]
    fn what_was_there_before_is_not_decoded_again() {
        let png = encoded(8, 8, ImageFormat::Png);
        let mut old = Pictures::default();
        let first = old.get(&png, None, None).unwrap();
        let mut new = Pictures::default();
        let second = new.get(&png, None, Some(&old)).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(new.known.len(), 1);
    }
}
