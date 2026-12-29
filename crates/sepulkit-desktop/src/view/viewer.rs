//! An image over the whole window, for a closer look, and what can be done with it.
//!
//! The window draws the frame around this and has the way back, see [`frame`](super::frame).

use std::{path::PathBuf, sync::Arc, time::Duration};

use ahp_types::common::Uri;
use bytes::Bytes;
use gpui_kit::{
    AnyElement, App, AppContext as _, BorderStyle, Bounds, ContentMask, Context, Corners,
    CursorStyle, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PinchEvent, Pixels, Point, Render, RenderImage, Role, ScrollDelta,
    ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    WeakEntity, Window, anchored,
    base::TestSupportExt as _,
    black, canvas,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        menu::PopupMenu,
        notification::Notification,
    },
    deferred, div, fill, outline, point,
    prelude::FluentBuilder as _,
    px, size, white,
};
use sepulkit_link::files::name_of_image;
use sepulkit_transcript::{
    gallery::{self, Image, Order, Source},
    pixels::{Behind, DAMAGED, Format, Large},
    safe,
    view::Transcript,
};

use super::{
    commands::{self, tip},
    files,
    icon::Icon,
    look::{FIRST, Look as _},
};
use crate::{
    image_file,
    link::Link,
    store::Store,
    words,
    zoom::{Shown, Stage, Zoom, of_wheel},
};

/// What takes less time than this isn't worth a word.
const PATIENCE: Duration = Duration::from_millis(400);

/// How long the window says that something has worked.
const SAID: Duration = Duration::from_secs(2);

/// Nobody drags an image by less than this. The hand isn't that still.
const STILL: Pixels = px(4.0);

/// How far a key moves the image, as a part of what's visible.
const KEY_STEP: f32 = 0.15;

/// The images next to the one on the screen are loaded, too, if all of them together need no more
/// memory than this.
const MOST_MEMORY: usize = 128 << 20;

/// The user doesn't want to see it any more.
pub struct Closed;

pub struct Viewer {
    link: Link,
    chat: Uri,
    /// It has small versions of the images.
    transcript: WeakEntity<Transcript>,
    images: Vec<Image>,
    at: usize,
    /// The user goes to later ones, or to earlier ones.
    goes_on: bool,
    /// Those that are in memory, or on their way.
    known: Vec<(usize, State)>,
    zoom: Zoom,
    /// The size of the image that the user has zoomed.
    zoomed: (u32, u32),
    /// Where the image can be, in the last picture of the window.
    place: Bounds<Pixels>,
    press: Option<Press>,
    /// A click belongs to this if it has started here. The second one of a double click on an image
    /// in the conversation hasn't.
    is_clicked: bool,
    sharpening: Option<Task<()>>,
    said: Option<(Said, Task<()>)>,
    menu: Option<Menu>,
    focus: FocusHandle,
}

/// What a click with the right button opens.
struct Menu {
    view: Entity<PopupMenu>,
    at: Point<Pixels>,
    _closed: Subscription,
}

enum State {
    Coming {
        /// It takes so long that the user should know.
        is_slow: bool,
        _work: Task<()>,
    },
    There(Box<Loaded>),
    Failed(SharedString),
}

struct Loaded {
    content: Bytes,
    /// What it is, also if it can't be shown.
    format: Option<Format>,
    shown: Result<Large, &'static str>,
    /// It has exactly as many pixels as it takes on the screen.
    exact: Option<Exact>,
}

type Exact = ((u32, u32), Arc<RenderImage>);

/// The mouse button is down.
struct Press {
    last: Point<Pixels>,
    has_moved: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    Copied,
    Saved,
}

/// What's drawn in one picture of the window.
struct Drawn {
    image: Arc<RenderImage>,
    at: Bounds<Pixels>,
    behind: Option<Hsla>,
    edge: Hsla,
}

/// What there's to see, for tests.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    /// The name of the image and what's known about it, as screen readers get it.
    pub label: String,
    /// Where it is in the window, and how many pixels of the screen one of its own takes.
    pub image: Option<(Bounds<Pixels>, f32)>,
    /// All of its pixels are there, and not only a small version.
    pub is_whole: bool,
    /// What the window has just said about it.
    pub said: &'static str,
}

impl EventEmitter<Closed> for Viewer {}

impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Viewer {
    /// `place` is where the image will be.
    pub fn new(
        link: Link,
        chat: Uri,
        transcript: WeakEntity<Transcript>,
        look: gallery::Look,
        place: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let gallery::Look { images, at } = look;
        let mut viewer = Self {
            link,
            chat,
            transcript,
            goes_on: at + 1 < images.len(),
            images,
            at,
            known: Vec::new(),
            zoom: Zoom::default(),
            zoomed: (0, 0),
            place,
            press: None,
            is_clicked: false,
            sharpening: None,
            said: None,
            menu: None,
            focus: cx.focus_handle(),
        };
        viewer.load(at, window, cx);
        viewer
    }

    fn image(&self) -> &Image {
        &self.images[self.at]
    }

    fn state(&self, at: usize) -> Option<&State> {
        let known = self.known.iter().find(|(known, _)| *known == at);
        known.map(|(_, state)| state)
    }

    fn loaded(&self) -> Option<&Loaded> {
        match self.state(self.at) {
            Some(State::There(loaded)) => Some(loaded),
            _ => None,
        }
    }

    fn large(&self) -> Option<&Large> {
        self.loaded()?.shown.as_ref().ok()
    }

    /// How many pixels the image really has, as soon as somebody knows it.
    fn size(&self, cx: &App) -> Option<(u32, u32)> {
        let large = self.large().map(|large| large.size);
        large
            .or_else(|| Some(self.small(cx)?.1))
            .or(self.image().size)
    }

    /// What there is until all of the image is there.
    fn small(&self, cx: &App) -> Option<(Arc<RenderImage>, (u32, u32))> {
        let transcript = self.transcript.upgrade()?;
        Transcript::small_image(&transcript, &self.image().source, cx)
    }

    /// Why the image can't be seen.
    fn problem(&self) -> Option<SharedString> {
        match self.state(self.at)? {
            State::Failed(why) => Some(why.clone()),
            State::There(loaded) => loaded.shown.as_ref().err().map(|why| (*why).into()),
            State::Coming { .. } => None,
        }
    }

    fn stage(&self, image: (u32, u32), window: &Window, cx: &App) -> Stage {
        let scale = window.scale_factor();
        let pixels = |length: Pixels| f32::from(length) * scale;
        // The buttons to the other images are at the sides.
        let sides = match self.images.len() {
            1 => cx.space(1.0),
            _ => cx.space(4.0),
        };
        Stage {
            image: (image.0 as f32, image.1 as f32),
            place: (
                pixels(self.place.size.width),
                pixels(self.place.size.height),
            ),
            edge: (pixels(sides), pixels(cx.space(0.8))),
            scale,
        }
    }

    /// A point of the window, as [`Zoom`] wants it.
    fn point(&self, at: Point<Pixels>, window: &Window) -> (f32, f32) {
        let at = at - self.place.origin;
        let scale = window.scale_factor();
        (f32::from(at.x) * scale, f32::from(at.y) * scale)
    }

    pub fn seen(&self, window: &Window, cx: &App) -> Seen {
        let size = self.size(cx).filter(|_| self.problem().is_none());
        let image = size.map(|size| {
            let stage = self.stage(size, window, cx);
            (self.bounds(&stage), self.zoom.factor(&stage))
        });
        Seen {
            label: self.label(cx).into(),
            image,
            is_whole: self.large().is_some(),
            said: match &self.said {
                Some((Said::Copied, _)) => "copied",
                Some((Said::Saved, _)) => "saved",
                None => "",
            },
        }
    }

    /// Where the image is in the window.
    fn bounds(&self, stage: &Stage) -> Bounds<Pixels> {
        let shown = self.zoom.shown(stage);
        let pixels = |length: f32| px(length / stage.scale);
        Bounds::new(
            self.place.origin + point(pixels(shown.x), pixels(shown.y)),
            size(pixels(shown.width), pixels(shown.height)),
        )
    }

    /// Changes how the image lies there. `change` gets the middle of the place, too.
    fn change_zoom(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Zoom, &Stage, (f32, f32)),
    ) {
        let Some(size) = self.size(cx).filter(|_| self.problem().is_none()) else {
            return;
        };
        let stage = self.stage(size, window, cx);
        let middle = (stage.place.0 / 2.0, stage.place.1 / 2.0);
        self.begin_with(size);
        change(&mut self.zoom, &stage, middle);
        cx.notify();
    }

    /// Images of the same size keep their place when the user goes from one to the next. That's how
    /// people see what's different between two screenshots.
    fn begin_with(&mut self, size: (u32, u32)) {
        if self.zoomed != size {
            self.zoomed = size;
            self.zoom = Zoom::default();
        }
    }
}

/// Going from image to image, and loading them.
impl Viewer {
    fn go_to(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) {
        if at == self.at || at >= self.images.len() {
            return;
        }
        self.goes_on = at > self.at;
        self.at = at;
        self.press = None;
        self.sharpening = None;
        self.said = None;
        if let Some((_, State::Failed(_))) = self.known.iter().find(|(known, _)| *known == at) {
            // Maybe it works by now.
            self.known.retain(|(known, _)| *known != at);
        }
        self.load_around(window, cx);
        cx.notify();
    }

    /// The one before this, or the one after it.
    fn step(&mut self, goes_on: bool, window: &Window, cx: &mut Context<Self>) {
        let at = match goes_on {
            true => self.at + 1,
            false => self.at.wrapping_sub(1),
        };
        self.go_to(at, window, cx);
    }

    /// Loads the image, and then those next to it, so that the user doesn't have to wait for them.
    fn load_around(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (before, after) = (self.at.wrapping_sub(1), self.at + 1);
        let next = if self.goes_on { after } else { before };
        let last = if self.goes_on { before } else { after };
        let mut memory = 0;
        let mut kept = Vec::new();
        for at in [self.at, next, last] {
            memory += self.memory(at);
            if at == self.at || memory <= MOST_MEMORY {
                kept.push(at);
            }
        }
        self.known.retain(|(known, _)| kept.contains(known));
        let is_there = matches!(
            self.state(self.at),
            Some(State::There(_) | State::Failed(_))
        );
        if self.state(self.at).is_none() {
            self.load(self.at, window, cx);
        } else if is_there && kept.contains(&next) && self.state(next).is_none() {
            self.load(next, window, cx);
        }
    }

    /// How much an image needs. One that isn't there yet could need as much as this one.
    fn memory(&self, at: usize) -> usize {
        let memory = |state: Option<&State>| match state {
            Some(State::There(loaded)) => {
                let pixels = loaded.shown.as_ref().ok();
                let pixels = pixels.map(|large| large.image.size(0));
                let pixels = pixels.map_or(0, |it| it.width.0 as usize * it.height.0 as usize);
                pixels * 4 + loaded.content.len()
            }
            _ => 0,
        };
        match memory(self.state(at)) {
            0 => memory(self.state(self.at)),
            memory => memory,
        }
    }

    fn load(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(image) = self.images.get(at) else {
            return;
        };
        // Usually, it has just the right size at once.
        let stage = self.stage((1, 1), window, cx);
        let prepare = move |content: Vec<u8>| {
            let shown = Large::read(&content);
            let exact = shown.as_ref().ok().and_then(|large| {
                let (width, height) = large.size;
                let image = (width as f32, height as f32);
                exact(large, &Zoom::default(), &Stage { image, ..stage })
            });
            Loaded {
                format: Format::of(&content),
                content: content.into(),
                shown,
                exact,
            }
        };
        let work = match &image.source {
            Source::Far(read) => {
                let (read, most) = (read.clone(), (u32::MAX, u32::MAX));
                let params = Order { read, most }.params(self.chat.clone());
                let link = self.link.clone();
                cx.background_spawn(async move {
                    let result = link.read(params).await;
                    let result = result.map_err(|problem| problem.to_string())?;
                    let content = gallery::content(&result).ok_or(DAMAGED)?;
                    Ok::<_, String>(prepare(content))
                })
            }
            Source::Here(data) => {
                let data = data.clone();
                cx.background_spawn(async move {
                    let content = data.content().ok_or(DAMAGED)?;
                    Ok(prepare(content))
                })
            }
        };
        let window = window.window_handle();
        let work = cx.spawn(async move |this, cx| {
            let slow = cx.background_executor().timer(PATIENCE);
            let told = this.clone();
            let telling = cx.spawn(async move |cx| {
                slow.await;
                let _ = told.update(cx, |this, cx| {
                    let known = this.known.iter_mut().find(|(known, _)| *known == at);
                    if let Some((_, State::Coming { is_slow, .. })) = known {
                        *is_slow = true;
                        cx.notify();
                    }
                });
            });
            let result = work.await;
            drop(telling);
            let _ = window.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.arrived(at, result, window, cx));
            });
        });
        let is_slow = false;
        self.known.push((
            at,
            State::Coming {
                is_slow,
                _work: work,
            },
        ));
    }

    fn arrived(
        &mut self,
        at: usize,
        result: Result<Loaded, String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let state = match result {
            Ok(loaded) => State::There(loaded.into()),
            Err(why) => State::Failed(safe::message(&why).into_owned().into()),
        };
        if let Some(known) = self.known.iter_mut().find(|(known, _)| *known == at) {
            known.1 = state;
        }
        self.load_around(window, cx);
        cx.notify();
    }

    /// What couldn't be loaded may work now.
    pub fn try_again(&mut self, window: &Window, cx: &mut Context<Self>) {
        let before = self.known.len();
        self.known
            .retain(|(_, state)| !matches!(state, State::Failed(_)));
        if self.known.len() < before {
            self.load_around(window, cx);
            cx.notify();
        }
    }
}

/// The image with exactly as many pixels as it takes on the screen, if that's fewer than it has.
/// Without that, small letters are hard to read.
fn exact(large: &Large, zoom: &Zoom, stage: &Stage) -> Option<Exact> {
    let size = wanted(zoom, stage)?;
    Some((size, large.smaller(size.0, size.1)?))
}

fn wanted(zoom: &Zoom, stage: &Stage) -> Option<(u32, u32)> {
    let Shown { width, height, .. } = zoom.shown(stage);
    (zoom.factor(stage) < 1.0).then_some((width as u32, height as u32))
}

/// What the user does with the mouse.
impl Viewer {
    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button may have it.
        window.focus(&self.focus, cx);
        self.is_clicked |= event.click_count == 1;
        self.press = Some(Press {
            last: event.position,
            has_moved: false,
        });
        cx.notify();
    }

    fn moved(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(press) = &mut self.press else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // It was released somewhere else.
            self.press = None;
            return cx.notify();
        }
        let by = event.position - press.last;
        if !press.has_moved && by.x.abs() < STILL && by.y.abs() < STILL {
            return;
        }
        press.has_moved = true;
        press.last = event.position;
        self.pan(by, window, cx);
    }

    fn released(&mut self, event: &MouseUpEvent, window: &Window, cx: &mut Context<Self>) {
        let press = self.press.take();
        cx.notify();
        let is_click = press.is_some_and(|press| !press.has_moved);
        if !is_click || !self.is_clicked {
            return;
        }
        let at = self.point(event.position, window);
        let shown = self.size(cx).map(|size| {
            let stage = self.stage(size, window, cx);
            self.zoom.shown(&stage)
        });
        let is_on_image = shown.is_some_and(|shown| shown.contains(at)) || self.problem().is_some();
        match event.click_count {
            1 if !is_on_image => cx.emit(Closed),
            2 if is_on_image => {
                self.change_zoom(window, cx, |zoom, stage, _| zoom.toggle(at, stage))
            }
            _ => {}
        }
    }

    fn open_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (focus, can_copy) = (self.focus.clone(), self.large().is_some());
        if self.file().is_none() {
            return;
        }
        let view = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu.action_context(focus);
            let menu = match can_copy {
                true => menu.menu("Copy", Box::new(commands::CopyImage)),
                false => menu,
            };
            menu.menu("Save as a file…", Box::new(commands::SaveImage))
                .menu("Open in another program", Box::new(commands::OpenImage))
        });
        view.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe_in(&view, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.menu = Some(Menu {
            view,
            at,
            _closed: closed,
        });
        cx.notify();
    }

    /// It's above everything else of the image, see [`Frame`](super::frame::Frame).
    fn menu(&self) -> Option<impl IntoElement> {
        let menu = self.menu.as_ref()?;
        let menu = anchored()
            .position(menu.at)
            .snap_to_window_with_margin(px(8.0))
            .child(menu.view.clone());
        Some(deferred(menu).with_priority(4))
    }

    fn pan(&mut self, by: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let by = (f32::from(by.x) * scale, f32::from(by.y) * scale);
        self.change_zoom(window, cx, |zoom, stage, _| zoom.pan(by, stage));
    }

    /// A wheel makes the image larger or smaller. On a touchpad, two fingers move it, because there
    /// are other ways to zoom on those.
    fn scrolled(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let at = self.point(event.position, window);
        let zooms = event.modifiers.control || event.modifiers.platform;
        match event.delta {
            ScrollDelta::Lines(lines) if lines.y != 0.0 => {
                self.change_zoom(window, cx, |zoom, stage, _| {
                    zoom.zoom_by(of_wheel(lines.y), at, stage);
                });
            }
            ScrollDelta::Lines(lines) => {
                let line = f32::from(cx.space(2.0));
                self.pan(point(px(lines.x * line), px(0.0)), window, cx);
            }
            ScrollDelta::Pixels(by) if zooms => {
                let by = (f32::from(by.y) / 200.0).clamp(-1.0, 1.0).exp();
                self.change_zoom(window, cx, |zoom, stage, _| zoom.zoom_by(by, at, stage));
            }
            ScrollDelta::Pixels(by) => self.pan(by, window, cx),
        }
    }

    fn pinched(&mut self, event: &PinchEvent, window: &Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let at = self.point(event.position, window);
        let by = (1.0 + event.delta).clamp(0.2, 5.0);
        self.change_zoom(window, cx, |zoom, stage, _| zoom.zoom_by(by, at, stage));
    }
}

/// What the user does with the image.
impl Viewer {
    /// It works for an image that can be seen.
    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(content) = self.large().and(self.loaded()).map(|it| it.content.clone()) else {
            return;
        };
        let done = sepulkit_editor::copy_image(content, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let is_done = done.await.unwrap_or(false);
            let _ = this.update_in(cx, |this, window, cx| match is_done {
                true => this.say(Said::Copied, cx),
                false => complain(sepulkit_editor::IN_USE, window, cx),
            });
        })
        .detach();
    }

    /// The content of the image and a name for its file.
    fn file(&self) -> Option<(Bytes, Format, String)> {
        let loaded = self.loaded()?;
        let format = loaded.format?;
        let name = name_of_image(&self.image().name, format.ending());
        Some((loaded.content.clone(), format, name))
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((content, format, name)) = self.file() else {
            return;
        };
        let path = files::choose_new(&name, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = path.await else { return };
            let save = move || image_file::save(&content, format, path);
            let saved = cx.background_spawn(async move { save() }).await;
            // The user may have closed the image in the meantime, but not the window.
            let _ = cx.update(|window, cx| match saved {
                Ok(_) => {
                    let _ = this.update(cx, |this, cx| this.say(Said::Saved, cx));
                }
                Err(problem) => complain(problem, window, cx),
            });
        })
        .detach();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Pictures have no store, and there's no other program for them either.
        let folder = cx.try_global::<Store>().map(|it| it.folder().to_owned());
        let (Some((content, _, name)), Some(folder)) = (self.file(), folder) else {
            return;
        };
        let copy = cx.background_spawn(async move { image_file::lend(&content, &name, &folder) });
        cx.spawn_in(window, async move |_, cx| {
            let copy: Result<PathBuf, _> = copy.await;
            let _ = cx.update(|window, cx| match copy {
                Ok(path) => files::open_file(&path, cx),
                Err(error) => {
                    let problem =
                        format!("Sepulkit can't make a copy for another program: {error}");
                    complain(problem, window, cx);
                }
            });
        })
        .detach();
    }

    /// Says for a moment that something has worked.
    fn say(&mut self, what: Said, cx: &mut Context<Self>) {
        let silence = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID).await;
            let _ = this.update(cx, |this, cx| {
                this.said = None;
                cx.notify();
            });
        });
        self.said = Some((what, silence));
        cx.notify();
    }
}

fn complain(problem: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::error(problem.into()), cx);
}

/// What keys do. They work wherever the focus is above the conversation.
impl Viewer {
    pub fn listen<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        element
            .key_context(commands::VIEWER)
            .on_action(cx.listener(|_, _: &commands::Leave, _, cx| cx.emit(Closed)))
            .on_action(
                cx.listener(|this, _: &commands::PreviousImage, window, cx| {
                    this.step(false, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &commands::NextImage, window, cx| {
                this.step(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::FirstImage, window, cx| {
                this.go_to(0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::LastImage, window, cx| {
                this.go_to(this.images.len() - 1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::GoLeft, window, cx| {
                this.arrow((1.0, 0.0), window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::GoRight, window, cx| {
                this.arrow((-1.0, 0.0), window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::GoUp, window, cx| {
                this.arrow((0.0, 1.0), window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::GoDown, window, cx| {
                this.arrow((0.0, -1.0), window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::ZoomIn, window, cx| {
                this.change_zoom(window, cx, |zoom, stage, at| {
                    zoom.zoom_by(crate::zoom::STEP, at, stage);
                });
            }))
            .on_action(cx.listener(|this, _: &commands::ZoomOut, window, cx| {
                this.change_zoom(window, cx, |zoom, stage, at| {
                    zoom.zoom_by(1.0 / crate::zoom::STEP, at, stage);
                });
            }))
            .on_action(cx.listener(|this, _: &commands::ZoomToFit, window, cx| {
                this.change_zoom(window, cx, |zoom, _, _| *zoom = Zoom::default());
            }))
            .on_action(cx.listener(|this, _: &commands::ZoomToPixels, window, cx| {
                this.change_zoom(window, cx, |zoom, stage, at| zoom.zoom_to(1.0, at, stage));
            }))
            .on_action(cx.listener(|this, _: &commands::CopyImage, window, cx| {
                this.copy(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::SaveImage, window, cx| {
                this.save(window, cx);
            }))
            .on_action(cx.listener(|this, _: &commands::OpenImage, window, cx| {
                this.open(window, cx);
            }))
    }

    /// Arrows move an image if some of it is hidden to the sides or up and down. If not, they lead to
    /// the other images.
    fn arrow(&mut self, by: (f32, f32), window: &Window, cx: &mut Context<Self>) {
        let hides = self.size(cx).map(|size| {
            let stage = self.stage(size, window, cx);
            self.zoom.hides(&stage)
        });
        let hides = hides.unwrap_or_default();
        if by.0 != 0.0 && !hides.0 {
            return self.step(by.0 < 0.0, window, cx);
        }
        self.change_zoom(window, cx, |zoom, stage, _| {
            let (width, height) = stage.place;
            zoom.pan((by.0 * width * KEY_STEP, by.1 * height * KEY_STEP), stage);
        });
    }
}

/// How it looks.
impl Viewer {
    /// What a screen reader says about the image on the screen.
    pub fn label(&self, cx: &App) -> SharedString {
        let details = self.details(cx);
        let problem = self.problem().unwrap_or_default();
        let parts = [&*self.image().name, &*details, &*problem];
        let parts = parts.into_iter().filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join(", ").into()
    }

    fn details(&self, cx: &App) -> String {
        let number = (self.images.len() > 1).then(|| {
            let of = self.images.len();
            format!("{} of {of}", self.at + 1)
        });
        let size = self.size(cx).filter(|_| self.problem().is_none());
        let size = size.map(|(width, height)| format!("{width} × {height}"));
        let bytes = self.loaded().map(|it| words::size(it.content.len() as u64));
        let parts = [number, size, bytes].into_iter().flatten();
        parts.collect::<Vec<_>>().join(" · ")
    }

    /// What's above the image: its name, and what can be done with it.
    pub fn bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let width = window.viewport_size().width;
        let (has_words, is_narrow) = (width >= cx.space(62.0), width < cx.space(42.0));
        let button = |id: &'static str, icon: Icon| {
            let button = Button::new(id).ghost().small();
            button.icon(icon.in_button())
        };
        let back = button("back", Icon::Left)
            .when(!is_narrow, |button| button.label("Back"))
            .tooltip("Back to the conversation  Esc")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)));
        let said = self.said.as_ref().map(|(said, _)| *said);
        let (can_copy, can_save) = (self.large().is_some(), self.file().is_some());
        let copy = match said {
            Some(Said::Copied) => button("copy", Icon::Check).label("Copied"),
            _ => button("copy", Icon::Copy).when(has_words, |button| button.label("Copy")),
        };
        let save = match said {
            Some(Said::Saved) => button("save", Icon::Check).label("Saved"),
            _ => button("save", Icon::Save).when(has_words, |button| button.label("Save")),
        };
        let open = button("open", Icon::Open).when(has_words, |button| button.label("Open"));
        let tools = div()
            .occlude()
            .flex_none()
            .flex()
            .items_center()
            .gap(cx.space(0.2))
            .children(self.zoom_buttons(window, cx))
            .child(
                copy.tooltip(tip("Copy the image", &commands::CopyImage))
                    .disabled(!can_copy)
                    .on_click(commands::run(commands::CopyImage)),
            )
            .child(
                save.tooltip(tip("Save it as a file", &commands::SaveImage))
                    .disabled(!can_save)
                    .on_click(commands::run(commands::SaveImage)),
            )
            .child(
                open.tooltip(tip("Open it in another program", &commands::OpenImage))
                    .disabled(!can_save)
                    .on_click(commands::run(commands::OpenImage)),
            );
        let name = div()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(SharedString::from(self.image().name.clone()));
        let details = div()
            .flex_shrink(FIRST)
            .min_w_0()
            .truncate()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(self.details(cx));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(cx.space(0.6))
            .child(div().occlude().flex_none().child(back))
            .child(name)
            .child(details)
            .child(div().flex_1())
            .child(tools)
            .into_any_element()
    }

    fn zoom_buttons(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let size = self.size(cx).filter(|_| self.problem().is_none())?;
        let stage = self.stage(size, window, cx);
        // Another image may just have come, see `begin_with`.
        let zoom = match self.zoomed == size {
            true => self.zoom,
            false => Zoom::default(),
        };
        let percent = (zoom.factor(&stage) * 100.0).round();
        let button = |id: &'static str, icon: Icon| {
            let button = Button::new(id).ghost().small();
            button.icon(icon.in_button())
        };
        let (text, action): (_, Box<dyn gpui_kit::Action>) = match zoom.is_fitting() {
            true => ("Every pixel of it", Box::new(commands::ZoomToPixels)),
            false => ("All of it", Box::new(commands::ZoomToFit)),
        };
        let number = Button::new("percent")
            .ghost()
            .small()
            .label(format!("{percent} %"))
            .tooltip(tip(text, &*action))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx));
        let buttons = div()
            .flex()
            .items_center()
            .pr(cx.space(0.4))
            .child(
                button("zoom-out", Icon::Less)
                    .tooltip(tip("Smaller", &commands::ZoomOut))
                    .on_click(commands::run(commands::ZoomOut)),
            )
            .child(
                div()
                    .min_w(cx.space(3.6))
                    .flex()
                    .justify_center()
                    .child(number),
            )
            .child(
                button("zoom-in", Icon::New)
                    .tooltip(tip("Larger", &commands::ZoomIn))
                    .on_click(commands::run(commands::ZoomIn)),
            );
        Some(buttons.into_any_element())
    }

    /// The way to the image before this one, or to the one after it.
    fn side(&self, goes_on: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_there = match goes_on {
            true => self.at + 1 < self.images.len(),
            false => self.at > 0,
        };
        let (id, icon, text) = match goes_on {
            true => ("next-image", Icon::Right, "The next one"),
            false => ("previous-image", Icon::Left, "The one before"),
        };
        let action: Box<dyn gpui_kit::Action> = match goes_on {
            true => Box::new(commands::NextImage),
            false => Box::new(commands::PreviousImage),
        };
        let theme = cx.theme();
        let button = Button::new(id)
            .ghost()
            .icon(icon.in_button())
            .tooltip(tip(text, &*action))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx));
        // It has to be visible on every image.
        let button = div()
            .occlude()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover.opacity(0.9))
            .child(button);
        let place = div().absolute().top_0().bottom_0().flex().items_center();
        let place = match goes_on {
            true => place.right(cx.space(0.7)),
            false => place.left(cx.space(0.7)),
        };
        is_there.then(|| place.child(button).into_any_element())
    }

    /// What's there instead of an image.
    fn words(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let middle = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(cx.space(0.6))
            .px(cx.space(4.0))
            .text_color(cx.quiet());
        if let Some(problem) = self.problem() {
            let can_change = matches!(self.state(self.at), Some(State::Failed(_)));
            let again = can_change.then(|| {
                let button = Button::new("again").outline().small().label("Try again");
                let again = cx.listener(|this: &mut Self, _, window: &mut Window, cx| {
                    this.try_again(window, cx);
                });
                div()
                    .occlude()
                    .pt(cx.space(0.4))
                    .child(button.on_click(again))
            });
            let warning = Icon::Warning.show(cx.space(1.8), cx.theme().warning);
            let middle = middle
                .child(warning)
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_color(cx.theme().foreground)
                        .child(SharedString::from(self.image().name.clone())),
                )
                .child(div().max_w(cx.space(40.0)).text_center().child(problem))
                .children(again);
            return Some(middle.into_any_element());
        }
        let is_slow = matches!(
            self.state(self.at),
            Some(State::Coming { is_slow: true, .. })
        );
        if !is_slow {
            return None;
        }
        let word = div()
            .px(cx.space(0.8))
            .py(cx.space(0.3))
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover.opacity(0.9))
            .child("Loading…");
        Some(middle.child(word).into_any_element())
    }

    /// Finds the place of the image for the next picture of the window, and what to draw there.
    fn lay_out(
        &mut self,
        place: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Drawn> {
        if self.place != place {
            self.place = place;
            // What's above the image says how large it is, and that has been drawn already.
            cx.notify();
        }
        if self.problem().is_some() {
            return None;
        }
        let size = self.size(cx)?;
        self.begin_with(size);
        let stage = self.stage(size, window, cx);
        let wanted = wanted(&self.zoom, &stage);
        let is_dark = cx.theme().mode.is_dark();
        let (image, behind) = match self.loaded() {
            Some(Loaded {
                shown: Ok(large),
                exact,
                ..
            }) => {
                let exact = exact.as_ref();
                let right = exact.filter(|(size, _)| Some(*size) == wanted);
                let image = right.map_or(&large.image, |(_, image)| image).clone();
                let behind = match large.behind {
                    Some(Behind::Light) if is_dark => Some(white()),
                    Some(Behind::Dark) if !is_dark => Some(black().opacity(0.85)),
                    _ => None,
                };
                if right.is_none() && wanted.is_some() {
                    self.sharpen(stage, cx);
                }
                (image, behind)
            }
            _ => (self.small(cx)?.0, None),
        };
        Some(Drawn {
            image,
            at: self.bounds(&stage),
            behind,
            edge: cx.theme().border,
        })
    }

    /// Makes a version with the right number of pixels. One after the other, because the user may
    /// just be changing the size of the window.
    fn sharpen(&mut self, stage: Stage, cx: &mut Context<Self>) {
        let Some(large) = self.large().filter(|_| self.sharpening.is_none()) else {
            return;
        };
        let (large, zoom, at) = (large.clone(), self.zoom, self.at);
        let work = cx.background_spawn(async move { exact(&large, &zoom, &stage) });
        self.sharpening = Some(cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                this.sharpening = None;
                let known = this.known.iter_mut().find(|(known, _)| *known == at);
                if let (Some((_, State::There(loaded))), Some(made)) = (known, made) {
                    loaded.exact = Some(made);
                    cx.notify();
                }
            });
        }));
    }
}

fn draw(place: Bounds<Pixels>, drawn: Option<Drawn>, window: &mut Window) {
    let Some(drawn) = drawn else { return };
    window.with_content_mask(Some(ContentMask { bounds: place }), |window| {
        let at = drawn.at;
        if let Some(behind) = drawn.behind {
            window.paint_quad(fill(at, behind));
        }
        let none = Corners::default();
        if let Err(error) = window.paint_image(at, at, none, drawn.image, 0, false) {
            tracing::warn!("can't draw an image: {error}");
        }
        // It could have the same colour as what's around it.
        let around = at.dilate(px(1.0));
        window.paint_quad(outline(around, drawn.edge, BorderStyle::Solid));
    });
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let picture = canvas(
            move |place, window, cx| this.update(cx, |this, cx| this.lay_out(place, window, cx)),
            |place, drawn, window, _| draw(place, drawn, window),
        );
        let is_movable = self.size(cx).is_some_and(|size| {
            let stage = self.stage(size, window, cx);
            let hides = self.zoom.hides(&stage);
            (hides.0 || hides.1) && self.zoomed == size
        });
        let cursor = match &self.press {
            _ if !is_movable => CursorStyle::Arrow,
            Some(press) if press.has_moved => CursorStyle::ClosedHand,
            _ => CursorStyle::OpenHand,
        };
        div()
            .id("image")
            .test_support()
            .relative()
            .size_full()
            .overflow_hidden()
            .role(Role::Image)
            .aria_label(self.label(cx))
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, event: &MouseDownEvent, window, cx| {
                    let at = event.position;
                    // Then the click is over, and nothing else takes the focus.
                    cx.defer_in(window, move |this, window, cx| {
                        this.open_menu(at, window, cx)
                    });
                }),
            )
            .on_mouse_move(cx.listener(|this, event, window, cx| this.moved(event, window, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.released(event, window, cx)),
            )
            .on_scroll(cx.listener(|this, event, window, cx| this.scrolled(event, window, cx)))
            .on_pinch(cx.listener(|this, event, window, cx| this.pinched(event, window, cx)))
            .child(picture.size_full())
            .children(self.words(cx))
            .children(self.side(false, cx))
            .children(self.side(true, cx))
            .children(self.menu())
    }
}
