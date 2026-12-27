//! Small pictures for the chips and larger ones for a closer look.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::{Context, RenderImage};
use image::{Frame, RgbaImage};
use kedge_core::blob::BlobId;

use super::Editor;
use crate::{
    content::{File, Image},
    fragment::{Chip, Picture},
    images::{self, Source},
};

/// Whoever drops a larger file doesn't want to show it to a model.
const LARGEST_FILE: u64 = 100 * 1024 * 1024;

/// How many are kept. Each takes up to 3 MB, and they can be made again.
const MOST: usize = 20;

#[derive(Default)]
pub struct Previews {
    /// `None` while one is on its way, or if there can't be one.
    known: HashMap<BlobId, Option<Preview>>,
    /// From old to new.
    order: VecDeque<BlobId>,
}

#[derive(Clone)]
pub struct Preview {
    pub small: Arc<RenderImage>,
    pub large: Arc<RenderImage>,
}

impl From<images::Previews> for Preview {
    fn from(previews: images::Previews) -> Self {
        Self {
            small: drawable(previews.small),
            large: drawable(previews.large),
        }
    }
}

/// GPUI wants blue first.
fn drawable(mut pixels: RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

impl Previews {
    pub fn of(&self, chip: &Chip) -> Option<&Preview> {
        let Chip::Image(picture) = chip else {
            return None;
        };
        self.known.get(&picture.image()?.blob)?.as_ref()
    }

    fn add(&mut self, blob: BlobId, preview: Preview) {
        self.order.retain(|known| *known != blob);
        self.order.push_back(blob.clone());
        self.known.insert(blob, Some(preview));
        if self.order.len() > MOST
            && let Some(oldest) = self.order.pop_front()
        {
            self.known.remove(&oldest);
        }
    }

    /// Makes the preview of an image that came with a draft or an earlier prompt.
    pub fn request(&mut self, chip: &Chip, cx: &mut Context<Editor>) {
        let Chip::Image(picture) = chip else {
            return;
        };
        let Some(Image { blob, content, .. }) = picture.image() else {
            return;
        };
        let Some(content) = content.clone().filter(|_| !self.known.contains_key(blob)) else {
            return;
        };
        let blob = blob.clone();
        self.known.insert(blob.clone(), None);
        let work = cx
            .background_executor()
            .spawn(async move { images::previews_of(&content).map(Preview::from) });
        cx.spawn(async move |editor, cx| {
            if let Some(preview) = work.await {
                let _ = editor.update(cx, |editor, cx| {
                    editor.previews.add(blob, preview);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Editor {
    /// Images become images, everything else stays a file.
    pub(super) fn chip_for(&mut self, file: File, cx: &mut Context<Self>) -> Chip {
        let ending = file.path.rsplit('.').next().unwrap_or_default();
        let is_image = [
            "png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "tif", "tiff",
        ]
        .iter()
        .any(|image| ending.eq_ignore_ascii_case(image));
        if !is_image {
            return Chip::File(Arc::new(file));
        }
        let path = file.path.clone();
        let picture = Arc::new(Picture::loading(Some(file)));
        let read = move || {
            let size = std::fs::metadata(&path).ok()?.len();
            let content = (size <= LARGEST_FILE).then(|| std::fs::read(&path))?;
            Some(Source::File(content.ok()?.into()))
        };
        self.load(picture.clone(), read, cx);
        Chip::Image(picture)
    }

    /// Gets an image on another thread, and shows it when it's there.
    pub(super) fn load(
        &mut self,
        picture: Arc<Picture>,
        read: impl FnOnce() -> Option<Source> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let name = picture.name().map(str::to_owned);
        let work = cx.background_executor().spawn(async move {
            let loaded = images::load(read()?, name)?;
            Some((loaded.image, Preview::from(loaded.previews)))
        });
        cx.spawn(async move |editor, cx| {
            let loaded = work.await;
            let _ = editor.update(cx, |editor, cx| {
                let image = loaded.map(|(image, preview)| {
                    editor.previews.add(image.blob.clone(), preview);
                    image
                });
                picture.arrived(image);
                editor.field.pictures_arrived();
                editor.follow_up(cx);
            });
        })
        .detach();
    }
}
