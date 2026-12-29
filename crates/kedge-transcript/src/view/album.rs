//! The images that are in memory, for all conversations together.
//!
//! They're decoded, and no larger than they're shown. All of them together don't need more than
//! [`MOST_MEMORY`], unless what's on the screen needs more. Those go first that nobody has needed for
//! the longest time.
//!
//! Each view says what it needs whenever it's laid out, see [`Album::need`].

use std::{collections::HashMap, sync::Arc};

use gpui_kit::{App, EntityId, Global, RenderImage, SharedString};

use crate::{
    gallery::{Source, fit},
    pixels::{self, Behind},
};

/// How much memory they may need together, in bytes.
pub const MOST_MEMORY: usize = 64 << 20;

/// After so many looks of others, a view is probably not on the screen any more. Then what it has
/// needed last can go, too.
const RECENT: u64 = 200;

/// An image, and how many pixels it can have on the screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    pub source: Source,
    pub most: (u32, u32),
}

impl Name {
    /// How many bytes it needs at most.
    pub fn memory(&self) -> usize {
        self.most.0 as usize * self.most.1 as usize * 4
    }
}

#[derive(Clone, Debug)]
pub enum State {
    Coming,
    There(Arc<Picture>),
    /// Why it can't be shown.
    Failed(Failure),
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub why: SharedString,
    /// It could work the next time, because it's about the way here and not about the image.
    pub can_change: bool,
}

/// An image that can be drawn.
#[derive(Debug)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    /// Its real size. It usually has fewer pixels here.
    pub size: (u32, u32),
    pub behind: Option<Behind>,
}

/// All that's known, by the views that need it. The same address can mean something else on another
/// host.
#[derive(Default)]
pub struct Album {
    owners: HashMap<EntityId, Owner>,
    /// How often any of them has said what it needs.
    looks: u64,
}

#[derive(Default)]
struct Owner {
    known: HashMap<Name, Known>,
    /// The number of its last look.
    last: u64,
}

struct Known {
    state: State,
    /// The last look that needed it.
    used: u64,
}

impl Global for Album {}

impl Album {
    pub fn get(cx: &App, owner: EntityId, name: &Name) -> Option<State> {
        let known = cx
            .try_global::<Self>()?
            .owners
            .get(&owner)?
            .known
            .get(name)?;
        Some(known.state.clone())
    }

    /// An image that's there in any size, until a larger one has been loaded. `owner` is a view of the
    /// same host.
    pub fn any_size(cx: &App, owner: EntityId, source: &Source) -> Option<Arc<Picture>> {
        let known = &cx.try_global::<Self>()?.owners.get(&owner)?.known;
        let same = known.iter().filter(|(name, _)| name.source == *source);
        let pictures = same.filter_map(|(_, known)| match &known.state {
            State::There(picture) => Some(picture),
            _ => None,
        });
        pictures.max_by_key(|it| it.image.size(0).width.0).cloned()
    }

    /// This is what a view needs now, and nothing else. Returns those of them that have to be loaded.
    pub fn need(&mut self, owner: EntityId, all: Vec<Name>) -> Vec<Name> {
        self.looks += 1;
        let owner = self.owners.entry(owner).or_default();
        let before = std::mem::replace(&mut owner.last, self.looks);
        let mut missing = Vec::new();
        for name in all {
            match owner.known.get_mut(&name) {
                // Whoever comes back to it wants to know whether it works by now.
                Some(known) if known.state.can_change() && known.used != before => {
                    owner.known.remove(&name);
                    missing.push(name);
                }
                Some(known) => known.used = self.looks,
                None => missing.push(name),
            }
        }
        missing
    }

    pub fn set(&mut self, owner: EntityId, name: Name, state: State) {
        let owner = self.owners.entry(owner).or_default();
        let used = owner.last;
        owner.known.insert(name, Known { state, used });
        self.make_room();
    }

    /// What couldn't be loaded is worth another try. Returns whether there's anything like that.
    pub fn try_again(&mut self, owner: EntityId) -> bool {
        let Some(owner) = self.owners.get_mut(&owner) else {
            return false;
        };
        let before = owner.known.len();
        owner.known.retain(|_, known| !known.state.can_change());
        owner.known.len() < before
    }

    /// The view is gone.
    pub fn forget(&mut self, owner: EntityId) {
        self.owners.remove(&owner);
    }

    /// How much memory all of them need, in bytes.
    pub fn memory(&self) -> usize {
        let all = self.owners.values().flat_map(|owner| owner.known.values());
        all.map(|known| known.state.memory()).sum()
    }

    fn make_room(&mut self) {
        let mut memory = self.memory();
        while memory > MOST_MEMORY {
            let all = self.owners.iter().flat_map(|(id, owner)| {
                let is_away = owner.last + RECENT < self.looks;
                let old = owner.known.iter().filter(move |(_, known)| {
                    let is_there = matches!(known.state, State::There(_));
                    is_there && (is_away || known.used < owner.last)
                });
                old.map(|(name, known)| (known.used, *id, name))
            });
            let Some((_, id, name)) = all.min_by_key(|(used, ..)| *used) else {
                return;
            };
            let name = name.clone();
            let gone = self
                .owners
                .get_mut(&id)
                .and_then(|it| it.known.remove(&name));
            memory -= gone.map_or(0, |known| known.state.memory());
        }
    }
}

impl State {
    fn can_change(&self) -> bool {
        matches!(self, Self::Failed(failure) if failure.can_change)
    }

    fn memory(&self) -> usize {
        let Self::There(picture) = self else {
            return 0;
        };
        let size = picture.image.size(0);
        size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
    }

    pub fn failed(why: impl Into<SharedString>, can_change: bool) -> Self {
        let why = why.into();
        Self::Failed(Failure { why, can_change })
    }

    /// Decodes the content of an image, which is `None` if even that can't be read. This takes a while.
    pub fn read(content: Option<&[u8]>, most: (u32, u32)) -> Self {
        let content = content.ok_or(pixels::DAMAGED);
        match content.and_then(|content| Picture::new(content, most)) {
            Ok(picture) => Self::There(Arc::new(picture)),
            Err(why) => Self::failed(why, false),
        }
    }
}

impl Picture {
    fn new(content: &[u8], most: (u32, u32)) -> Result<Self, &'static str> {
        let decoded = pixels::decode(content)?;
        let size = (decoded.width(), decoded.height());
        let (width, height) = fit(size, (most.0 as f32, most.1 as f32));
        let shown = pixels::shrink(decoded, width.round() as u32, height.round() as u32);
        let shown = shown.into_rgba8();
        Ok(Self {
            behind: pixels::behind(&shown),
            image: pixels::for_screen(shown),
            size,
        })
    }
}

#[cfg(test)]
mod tests {
    use base64::{Engine, prelude::BASE64_STANDARD};
    use image::ImageFormat;

    use super::*;
    use crate::{contents::Read, pixels::samples};

    fn read(base64: &str, most: (u32, u32)) -> State {
        let content = BASE64_STANDARD.decode(base64).ok();
        State::read(content.as_deref(), most)
    }

    fn name(number: usize) -> Name {
        Name {
            source: Source::Far(Read::whole(&format!("x:/{number}"), None)),
            most: (1_000, 1_000),
        }
    }

    fn picture() -> State {
        let png = samples::encoded(1_000, 1_000, ImageFormat::Png);
        read(&png, (1_000, 1_000))
    }

    #[test]
    fn what_was_not_needed_for_the_longest_time_goes_first() {
        let (here, there) = (EntityId::from(1), EntityId::from(2));
        let mut album = Album::default();
        let picture = picture();
        assert_eq!(picture.memory(), 4_000_000);
        for number in 0..40 {
            let owner = if number < 5 { there } else { here };
            assert_eq!(album.need(owner, vec![name(number)]), [name(number)]);
            album.set(owner, name(number), picture.clone());
            assert!(album.memory() <= MOST_MEMORY);
        }
        let last: Vec<Name> = (25..40).map(name).collect();
        assert_eq!(album.need(here, last.clone()), []);
        assert_eq!(album.need(here, vec![name(24)]), [name(24)]);
        // Two views next to each other don't take anything away from each other.
        assert_eq!(album.need(there, vec![name(3), name(4)]), [name(3)]);
        // What's needed now stays, also if that's too much.
        let more: Vec<Name> = (0..30).map(name).collect();
        for name in album.need(here, more.clone()) {
            album.set(here, name, picture.clone());
        }
        assert_eq!(album.need(here, more.clone()), []);
        assert_eq!(album.need(there, vec![name(4)]), []);
        // After a while, it's clear that nobody sees the other one any more.
        for _ in 0..=RECENT {
            album.need(here, more.clone());
        }
        album.set(here, name(31), picture.clone());
        assert_eq!(album.need(there, vec![name(4)]), [name(4)]);
        album.forget(here);
        assert_eq!(album.memory(), 0);
    }

    #[test]
    fn a_broken_connection_is_no_reason_to_give_up() {
        let (owner, other) = (EntityId::from(1), EntityId::from(2));
        let mut album = Album::default();
        let [lost, damaged] = [name(1), name(2)];
        let both = || vec![lost.clone(), damaged.clone()];
        assert_eq!(album.need(owner, both()), both());
        let fail = |album: &mut Album| {
            album.set(owner, lost.clone(), State::failed("Lost", true));
            album.set(owner, damaged.clone(), State::failed("Damaged", false));
        };
        fail(&mut album);
        // As long as somebody looks at it, it stays like that, whatever others do.
        for _ in 0..3 {
            assert_eq!(album.need(owner, both()), []);
            album.need(other, both());
        }
        assert_eq!(album.need(owner, Vec::new()), []);
        assert_eq!(album.need(owner, both()), std::slice::from_ref(&lost));
        fail(&mut album);
        assert!(album.try_again(owner));
        assert!(!album.try_again(owner));
        assert_eq!(album.need(owner, both()), [lost]);
    }

    #[test]
    fn an_image_has_no_more_pixels_than_somebody_can_see() {
        let png = samples::encoded(400, 200, ImageFormat::Png);
        let State::There(picture) = read(&png, (100, 100)) else {
            panic!();
        };
        let pixels = picture.image.size(0);
        assert_eq!((pixels.width.0, pixels.height.0), (100, 50));
        assert_eq!((picture.size, picture.behind), ((400, 200), None));
        for (data, expected) in [
            ("no Base64!", "damaged"),
            ("aGVsbG8=", "this kind"),
            (&*samples::claims_to_be_huge(100_000), "too large"),
            // Only its first part has arrived.
            (&png[..png.len() / 8 * 4], "damaged"),
        ] {
            let State::Failed(failure) = read(data, (100, 100)) else {
                panic!("{expected}");
            };
            assert!(failure.why.contains(expected), "{failure:?}");
        }
    }
}
