//! Small pictures for the chips and larger ones for a closer look.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FutureExt as _, Global, RenderImage,
};
use image::{Frame, RgbaImage};
use sepulkit_core::blob::BlobId;

use super::Editor;
use crate::{
    content::{File, Image},
    fragment::{Chip, Picture},
    images::{self, Source},
};

/// Whoever drops a larger file doesn't want to show it to a model.
const LARGEST_FILE: u64 = 100 * 1024 * 1024;

/// How many are kept, if there aren't more of them in view. Each takes up to 3 MB, and they can be
/// made again.
const MOST: usize = 20;

/// Nothing waits any longer for an image, for example from a drive that doesn't answer.
const LONGEST: Duration = Duration::from_secs(60);

/// Tells all editors about each image that was read or turned out to be unreadable. Copies of a chip
/// can be in several editors, and the one that has started to read the image may be gone.
pub struct Announcer;

pub struct Arrived(pub Arc<Picture>);

impl EventEmitter<Arrived> for Announcer {}

struct Shared(Entity<Announcer>);

impl Global for Shared {}

pub fn announcer(cx: &mut App) -> Entity<Announcer> {
    if !cx.has_global::<Shared>() {
        let announcer = cx.new(|_| Announcer);
        cx.set_global(Shared(announcer));
    }
    cx.global::<Shared>().0.clone()
}

#[derive(Default)]
pub struct Previews {
    /// `None` while one is on its way, or if there can't be one.
    known: HashMap<BlobId, Option<Preview>>,
    /// From old to new.
    order: VecDeque<BlobId>,
    /// Those that the user sees. Without them, they would be made again for each frame.
    visible: HashSet<BlobId>,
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
        while self.order.len() > MOST {
            let visible = &self.visible;
            let oldest = self.order.iter().position(|it| !visible.contains(it));
            let Some(oldest) = oldest.and_then(|index| self.order.remove(index)) else {
                break;
            };
            self.known.remove(&oldest);
        }
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.order.len()
    }

    /// Call this before the requests for the chips of a frame.
    pub fn start_frame(&mut self) {
        self.visible.clear();
    }

    /// Makes the preview of an image that came with a draft or an earlier prompt.
    pub fn request(&mut self, chip: &Chip, cx: &mut Context<Editor>) {
        let Chip::Image(picture) = chip else {
            return;
        };
        let Some(Image { blob, content, .. }) = picture.image() else {
            return;
        };
        self.visible.insert(blob.clone());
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
    /// For a file on the user's device. Images become images, everything else stays a file.
    pub(super) fn chip_for(&mut self, mut file: File, cx: &mut Context<Self>) -> Chip {
        file.is_here = self.device.is_elsewhere;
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
        let announcer = announcer(cx);
        cx.spawn(async move |editor, cx| {
            let executor = cx.background_executor().clone();
            let loaded = work.with_timeout(LONGEST, &executor).await;
            let image = loaded.ok().flatten().map(|(image, preview)| {
                let blob = image.blob.clone();
                let _ = editor.update(cx, |editor, _| editor.previews.add(blob, preview));
                image
            });
            picture.arrived(image);
            announcer.update(cx, |_, cx| cx.emit(Arrived(picture)));
        })
        .detach();
    }

    pub(super) fn picture_arrived(&mut self, picture: &Picture, cx: &mut Context<Self>) {
        if self.field.picture_arrived(picture) {
            self.follow_up(cx);
        }
    }
}
