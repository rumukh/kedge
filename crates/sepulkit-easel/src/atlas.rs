//! The pictures of letters and icons that a window needs again and again.

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use anyhow::Result;
use gpui_kit::{
    AtlasKey, AtlasTextureId, AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size, TileId,
};

/// One of them. If it has colours, there are four bytes for each pixel: blue, green, red and how much
/// of it there is. Otherwise, there's only the last one.
pub struct Tile {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct Known {
    keys: HashMap<AtlasKey, AtlasTile>,
    tiles: Vec<Arc<Tile>>,
}

/// Each of them is a texture of its own, by its number.
#[derive(Default)]
pub struct Atlas(Mutex<Known>);

impl Atlas {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn tile(&self, tile: &AtlasTile) -> Option<Arc<Tile>> {
        let number = tile.texture_id.index as usize;
        self.known().tiles.get(number).cloned()
    }
}

impl PlatformAtlas for Atlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        let mut known = self.known();
        if let Some(tile) = known.keys.get(&key) {
            return Ok(Some(*tile));
        }
        let Some((size, bytes)) = build()? else {
            return Ok(None);
        };
        let number = known.tiles.len() as u32;
        let tile = AtlasTile {
            texture_id: AtlasTextureId {
                index: number,
                kind: key.texture_kind(),
            },
            tile_id: TileId(number),
            padding: 0,
            bounds: Bounds {
                origin: Point::default(),
                size,
            },
        };
        known.tiles.push(Arc::new(Tile {
            width: size.width.0.max(0) as usize,
            height: size.height.0.max(0) as usize,
            bytes: bytes.into_owned(),
        }));
        known.keys.insert(key, tile);
        Ok(Some(tile))
    }

    fn remove(&self, key: &AtlasKey) {
        self.known().keys.remove(key);
    }

    fn remove_where(&self, predicate: &mut dyn FnMut(&AtlasKey) -> bool) {
        self.known().keys.retain(|key, _| !predicate(key));
    }

    fn texture_bytes(&self, texture: AtlasTextureId) -> usize {
        let known = self.known();
        let tile = known.tiles.get(texture.index as usize);
        tile.map_or(0, |tile| tile.bytes.len())
    }

    fn take_glyphs_invalidated(&self) -> bool {
        false
    }
}
