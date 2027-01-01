//! The images of a conversation. Each one has its place before it's there, so nothing moves when it
//! arrives. Only those are loaded that somebody sees, or is about to see.

use std::{collections::VecDeque, ops::Range, sync::Arc};

use ahp_types::commands::ResourceReadResult;
use gpui_kit::{prelude::*, *};

use super::{
    Transcript,
    album::{Album, Failure, MOST_MEMORY, Name, Picture, State},
    icon::Icon,
    palette::{Class, Palette},
    row::{BUBBLE, RowView, inside, nested, sized},
};
use crate::{
    document::{Content, Row},
    gallery::{self, Image, Kind, Order, Place, Source, fit},
    pixels::Behind,
    safe,
    spot::Spot,
    want::Want,
    words,
};

/// So many are loaded at the same time.
const AT_ONCE: usize = 4;

/// An image is loaded when it's as many heights of the view away from it.
const NEARBY: f32 = 1.0;

/// All images that are visible or close to that don't need more memory than this. If those that are
/// visible do, there's nothing left for the others.
const MOST_AT_A_TIME: usize = MOST_MEMORY / 2;

/// What has to be loaded.
#[derive(Default)]
pub struct Queue {
    waiting: VecDeque<Name>,
    /// How many are on their way.
    loading: usize,
    /// Whether there were any images the last time.
    has_any: bool,
}

/// How wide the images and recordings of a row can be.
pub fn space(row: &Row, width: Pixels, palette: &Palette) -> Pixels {
    let inside = inside(row, width, palette);
    match &*row.content {
        Content::Prompt(_) => inside - palette.space(BUBBLE) * 2.0,
        Content::Block { block, .. } => inside - nested(block, palette),
        _ => inside,
    }
}

/// How high the images of a row are.
pub fn height(row: &Row, width: Pixels, palette: &Palette) -> f32 {
    row.content.images().map_or(0.0, |(kind, images)| {
        let width = space(row, width, palette);
        gallery::places(kind, images, width.into(), palette.size.into()).height
    })
}

impl Transcript {
    /// Finds out which images somebody needs now, and loads those that aren't there.
    pub(super) fn look_for_images(&mut self, cx: &mut Context<Self>) {
        let near = self.scroll.near(self.scroll.height() * NEARBY);
        let names = self.images_in(near);
        let had_any = std::mem::replace(&mut self.images.has_any, !names.is_empty());
        if !had_any && names.is_empty() {
            return;
        }
        let owner = cx.entity_id();
        self.images.waiting = cx.default_global::<Album>().need(owner, names).into();
        self.load_images(cx);
    }

    /// How many images are on the screen, and how many of them can be seen by now. This is for tests.
    pub fn images_on_screen(&self, cx: &Context<Self>) -> (usize, usize) {
        let names = self.images_in(self.visible());
        let owner = cx.entity_id();
        let is_there = |name: &&Name| matches!(Album::get(cx, owner, name), Some(State::There(_)));
        (names.len(), names.iter().filter(is_there).count())
    }

    /// Call this when an image isn't large any more, see [`Want::Look`].
    pub fn has_come_back(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.comes_back = false;
        // The user may have closed it by going somewhere else, and that only happens after this.
        cx.defer_in(window, |_, window, cx| {
            cx.defer_in(window, |this, window, cx| {
                if !this.focus.contains_focused(window, cx) && !this.comes_back {
                    this.set_current(None, cx);
                }
            });
        });
    }

    /// What there is of an image already, until all of it is there.
    pub fn small_image(
        this: &Entity<Self>,
        source: &Source,
        cx: &App,
    ) -> Option<(Arc<RenderImage>, (u32, u32))> {
        let picture = Album::any_size(cx, this.entity_id(), source)?;
        Some((picture.image.clone(), picture.size))
    }

    /// The images of these rows. Those that are visible come first, and then those that are close to
    /// them.
    fn images_in(&self, near: Range<usize>) -> Vec<Name> {
        let (rows, palette) = (self.document.rows(), &self.shared.palette);
        let font = f32::from(palette.size);
        let visible = self.visible();
        let others = (visible.end..near.end).chain((near.start..visible.start).rev());
        let mut names = Vec::new();
        let mut memory = 0;
        for index in visible.clone().chain(others) {
            let Some((kind, images)) = rows[index].content.images() else {
                continue;
            };
            let width = space(&rows[index], self.width, palette);
            let most = gallery::most(kind, images.len(), font, self.scale);
            for (number, _) in gallery::places(kind, images, width.into(), font).images {
                let source = images[number].source.clone();
                let name = Name { source, most };
                memory += name.memory();
                if memory > MOST_AT_A_TIME && !visible.contains(&index) {
                    return names;
                }
                // Somebody can have sent the same one twice.
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }

    fn load_images(&mut self, cx: &mut Context<Self>) {
        while self.images.loading < AT_ONCE
            && let Some(name) = self.images.waiting.pop_front()
        {
            self.images.loading += 1;
            let (owner, most) = (cx.entity_id(), name.most);
            let album = cx.default_global::<Album>();
            album.set(owner, name.clone(), State::Coming);
            match name.source.clone() {
                Source::Far(read) => cx.emit(Want::Image(Order { read, most })),
                Source::Here(data) => {
                    let read = move || State::read(data.content().as_deref(), most);
                    self.make_image(name, read, cx);
                }
            }
        }
    }

    /// The content of an image has arrived, or this is why it hasn't, see [`Want::Image`].
    pub fn image_loaded(
        &mut self,
        order: &Order,
        result: Result<ResourceReadResult, String>,
        cx: &mut Context<Self>,
    ) {
        let most = order.most;
        let source = Source::Far(order.read.clone());
        let name = Name { source, most };
        match result {
            Ok(result) => {
                let read = move || State::read(gallery::content(&result).as_deref(), most);
                self.make_image(name, read, cx);
            }
            Err(why) => {
                let why = safe::message(&why).into_owned();
                self.image_made(name, State::failed(why, true), cx);
            }
        }
    }

    /// Decoding takes a while, so the thread of the window doesn't do that.
    fn make_image(
        &self,
        name: Name,
        read: impl FnOnce() -> State + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let made = cx.background_spawn(async move { read() });
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| this.image_made(name, made, cx));
        })
        .detach();
    }

    fn image_made(&mut self, name: Name, state: State, cx: &mut Context<Self>) {
        let owner = cx.entity_id();
        if !matches!(Album::get(cx, owner, &name), Some(State::Coming)) {
            return;
        }
        let source = name.source.clone();
        cx.default_global::<Album>().set(owner, name, state);
        for view in self.views.values() {
            if view.read(cx).has_image(&source) {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        self.images.loading -= 1;
        self.load_images(cx);
    }

    /// The host can be reached again, so what couldn't be loaded is worth another try.
    pub fn try_images_again(&mut self, cx: &mut Context<Self>) {
        let owner = cx.entity_id();
        if self.images.has_any && cx.default_global::<Album>().try_again(owner) {
            self.views.clear();
            cx.notify();
        }
    }
}

impl RowView {
    /// Whether this image is in there, visible or not.
    fn has_image(&self, source: &Source) -> bool {
        let images = self.row().content.images();
        images.is_some_and(|(_, images)| images.iter().any(|image| image.source == *source))
    }

    /// The images of this row.
    pub(super) fn images(&self, window: &Window, cx: &App) -> Option<Div> {
        let (kind, images) = self.row().content.images()?;
        let palette = self.palette();
        let font = f32::from(palette.size);
        let width = space(self.row(), self.width(), palette);
        let places = gallery::places(kind, images, width.into(), font);
        let most = gallery::most(kind, images.len(), font, window.scale_factor());
        let owner = self.shared().transcript.entity_id();
        let shown = places.images.iter().map(|&(number, place)| {
            let image = &images[number];
            let source = image.source.clone();
            let state = Album::get(cx, owner, &Name { source, most });
            let spot = Spot::Image(number);
            let frame = at(place, window).id(("image", number));
            let ring = self.is_at(spot).then(|| {
                let ring = div().absolute().inset_0().rounded(palette.radius);
                ring.border_2().border_color(palette.ring)
            });
            match state {
                Some(State::There(picture)) => self.picture(frame, &picture, kind, place, window),
                Some(State::Failed(failure)) => self.no_picture(frame, &failure, image, place),
                None | Some(State::Coming) => {
                    let icon = Icon::Image.show(palette.space(1.4), palette.muted.opacity(0.5));
                    centered(frame).bg(palette.chip).child(icon)
                }
            }
            .children(ring)
            .debug_selector(|| format!("image {number}"))
            .role(accesskit::Role::Image)
            .aria_label(image.name.clone())
            .rounded(palette.radius)
            .cursor_pointer()
            // Otherwise, a selection would start here.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.act(spot))
        });
        let shown: Vec<Stateful<Div>> = shown.collect();
        let hidden = places.hidden.map(|(count, place)| {
            centered(at(place, window))
                .id("more")
                .debug_selector(|| format!("{count} more"))
                .role(accesskit::Role::Button)
                .aria_label(words::count(count, "more image", "more images"))
                .rounded(palette.radius)
                .bg(palette.surface)
                .hover(|style| style.bg(palette.hover))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // The one right before those that are visible.
                .on_click(self.act(Spot::Image(count - 1)))
                .child(sized(&palette.look(Class::Small)).child(format!("+{count}")))
        });
        let row = div().relative().flex_none().w_full().h(px(places.height));
        Some(row.children(shown).children(hidden))
    }

    /// An image in its place. What's large starts at the left, like the text around it.
    fn picture(
        &self,
        frame: Stateful<Div>,
        picture: &Picture,
        kind: Kind,
        place: Place,
        window: &Window,
    ) -> Stateful<Div> {
        let palette = self.palette();
        let (width, height) = fit(picture.size, (place.width, place.height));
        let (width, height) = (snap(width, window), snap(height, window));
        let is_dark = palette.background.l < 0.5;
        let behind = match picture.behind {
            Some(Behind::Light) if is_dark => Some(white()),
            Some(Behind::Dark) if !is_dark => Some(black().opacity(0.85)),
            _ => None,
        };
        // It could have the same colour as what's around it.
        let edge = div()
            .absolute()
            .inset_0()
            .rounded(palette.radius)
            .border_1()
            .border_color(palette.border.opacity(0.7));
        let image = img(picture.image.clone()).rounded(palette.radius);
        let picture = div()
            .relative()
            .flex_none()
            .rounded(palette.radius)
            .when_some(behind, Styled::bg)
            .child(image.w(width).h(height))
            .child(edge);
        match kind {
            Kind::Large => frame.child(picture),
            Kind::Strip => centered(frame).bg(palette.surface).child(picture),
        }
    }

    /// Says in its place why it isn't there.
    fn no_picture(
        &self,
        frame: Stateful<Div>,
        failure: &Failure,
        image: &Image,
        place: Place,
    ) -> Stateful<Div> {
        let palette = self.palette();
        let look = palette.look(Class::Small);
        let (letter, line) = (f32::from(look.size), f32::from(look.line));
        let icon = palette.space(1.2);
        let lines = (place.height / line - 0.2).floor();
        let has_text = place.width > letter * 5.0 && lines >= 2.0;
        let is_flat = place.height < line * 4.0 && place.width > place.height * 4.0;
        // The words say more.
        let has_icon = !has_text || is_flat || place.height > line * 4.0 + f32::from(icon);
        let text = has_text.then(|| {
            let name = SharedString::from(image.name.clone());
            let why = div()
                .w_full()
                .text_ellipsis()
                .line_clamp(lines as usize - 1);
            sized(&look)
                .debug_selector(|| format!("{}: {}", image.name, failure.why))
                .min_w_0()
                .map(|text| match is_flat {
                    true => text.flex_1(),
                    false => text.w_full().px(palette.space(0.4)).text_center(),
                })
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_color(palette.text)
                        .child(name),
                )
                .child(why.child(failure.why.clone()))
        });
        let icon = has_icon.then(|| Icon::Warning.show(icon, palette.warning));
        let frame = match is_flat {
            true => frame
                .flex()
                .items_center()
                .gap(palette.space(0.7))
                .px(palette.space(0.8)),
            false => centered(frame).flex_col(),
        };
        frame
            .bg(palette.chip)
            .border_1()
            .border_color(palette.text.opacity(0.12))
            .children(icon)
            .children(text)
    }
}

/// An image is only sharp if it starts with a whole pixel of the screen.
fn snap(length: f32, window: &Window) -> Pixels {
    window.pixel_snap(px(length))
}

fn at(place: Place, window: &Window) -> Div {
    div()
        .absolute()
        .overflow_hidden()
        .left(snap(place.x, window))
        .top(snap(place.y, window))
        .w(snap(place.width, window))
        .h(snap(place.height, window))
}

fn centered<E: Styled>(element: E) -> E {
    element.flex().items_center().justify_center()
}
