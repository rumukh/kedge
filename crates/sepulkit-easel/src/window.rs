//! A window that only exists in memory.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use futures_channel::oneshot;
use gpui_kit::*;
use image::RgbaImage;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle as RawHandle,
};

use crate::{Canvases, atlas::Atlas, paint::paint};

type OnFrame = Box<dyn FnMut(RequestFrameOptions)>;

/// What's painted on.
pub struct Canvas {
    size: Cell<Size<Pixels>>,
    scale: f32,
    atlas: Arc<Atlas>,
    on_frame: RefCell<Option<OnFrame>>,
    painted: RefCell<Option<RgbaImage>>,
}

impl Canvas {
    pub fn new(size: Size<Pixels>, scale: f32) -> Self {
        Self {
            size: Cell::new(size),
            scale,
            atlas: Arc::default(),
            on_frame: RefCell::default(),
            painted: RefCell::default(),
        }
    }

    /// Asks GPUI for a picture, as a screen does many times a second.
    pub fn draw_now(&self) {
        let Some(mut on_frame) = self.on_frame.take() else {
            return;
        };
        on_frame(RequestFrameOptions {
            require_presentation: true,
            force_render: true,
            ..Default::default()
        });
        self.on_frame.borrow_mut().get_or_insert(on_frame);
    }

    pub fn take(&self) -> Option<RgbaImage> {
        self.painted.take()
    }
}

pub struct InMemory {
    canvas: Rc<Canvas>,
    id: WindowId,
    all: Canvases,
    input: Option<PlatformInputHandler>,
}

impl InMemory {
    pub fn new(canvas: Rc<Canvas>, id: WindowId, all: Canvases) -> Self {
        Self {
            canvas,
            id,
            all,
            input: None,
        }
    }
}

impl Drop for InMemory {
    fn drop(&mut self) {
        self.all.borrow_mut().remove(&self.id);
    }
}

impl HasWindowHandle for InMemory {
    fn window_handle(&self) -> Result<RawHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for InMemory {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for InMemory {
    fn draw(&self, scene: &Scene) {
        let size = self.canvas.size.get();
        let pixels = |length: Pixels| (f32::from(length) * self.canvas.scale).ceil().max(1.0);
        let size = (pixels(size.width) as u32, pixels(size.height) as u32);
        let painted = paint(scene, size, &self.canvas.atlas);
        self.canvas.painted.replace(Some(painted));
    }

    fn on_request_frame(&self, callback: OnFrame) {
        self.canvas.on_frame.replace(Some(callback));
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.canvas.atlas.clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        // That's only right for one kind of screen.
        false
    }

    fn scale_factor(&self) -> f32 {
        self.canvas.scale
    }

    fn content_size(&self) -> Size<Pixels> {
        self.canvas.size.get()
    }

    fn resize(&mut self, size: Size<Pixels>) {
        self.canvas.size.set(size);
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: Point::default(),
            size: self.canvas.size.get(),
        }
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }

    fn set_input_handler(&mut self, input: PlatformInputHandler) {
        self.input = Some(input);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.input.take()
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    #[cfg(windows)]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND::default()
    }

    // There's no user.

    fn is_maximized(&self) -> bool {
        false
    }

    fn is_active(&self) -> bool {
        false
    }

    fn is_hovered(&self) -> bool {
        false
    }

    fn is_fullscreen(&self) -> bool {
        false
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    fn mouse_position(&self) -> Point<Pixels> {
        point(px(-1.0), px(-1.0))
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn prompt(
        &self,
        _: PromptLevel,
        _: &str,
        _: Option<&str>,
        _: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}
    fn set_title(&mut self, _: &str) {}
    fn set_background_appearance(&self, _: WindowBackgroundAppearance) {}
    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn update_ime_position(&self, _: Bounds<Pixels>) {}
    fn on_input(&self, _: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {}
    fn on_active_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_visibility_change(&self, _: Box<dyn FnMut(WindowVisibility)>) {}
    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_resize(&self, _: Box<dyn FnMut(Size<Pixels>, f32)>) {}
    fn on_moved(&self, _: Box<dyn FnMut()>) {}
    fn on_display_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_hit_test_window_control(&self, _: Box<dyn FnMut() -> Option<WindowControlArea>>) {}
    fn on_close(&self, _: Box<dyn FnOnce()>) {}
    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}
}
