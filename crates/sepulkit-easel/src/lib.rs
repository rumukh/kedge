//! Pictures of what GPUI would show, without a window.
//!
//! The app lays everything out as always, with the fonts of this computer. But its windows only exist
//! in memory, and the processor paints them. So nobody sees anything, it needs no graphics card and no
//! screen, and there's never anything else in the picture.
//!
//! ```ignore
//! let (app, easel) = Easel::new(2.0);
//! app.run(move |cx| {
//!     cx.spawn(async move |cx| {
//!         let window = cx.open_window(options, |window, cx| …)?;
//!         let picture = easel.paint(window.into());
//!         …
//!     }).detach();
//! });
//! ```

use std::{cell::RefCell, collections::HashMap, io::Cursor, rc::Rc};

use gpui_kit::{
    AnyWindowHandle, Application, QuitMode, WindowId, WindowingRequest, platform::current_platform,
};
use image::{ImageFormat, ImageResult, RgbaImage};

mod atlas;
mod paint;
mod path;
mod platform;
mod window;

use platform::OnEasel;
use window::Canvas;

/// All windows that are open.
type Canvases = Rc<RefCell<HashMap<WindowId, Rc<Canvas>>>>;

#[derive(Clone)]
pub struct Easel(Canvases);

impl Easel {
    /// An app whose windows are only in memory. `scale` is how many pixels a picture has for one of
    /// GPUI's.
    pub fn new(scale: f32) -> (Application, Self) {
        let canvases = Canvases::default();
        let platform = OnEasel::new(current_platform(false), canvases.clone(), scale);
        // So nothing on this computer notices that there's an app.
        let app = Application::with_platform(Rc::new(platform));
        let app = app
            .with_windowing(WindowingRequest::Headless)
            .with_quit_mode(QuitMode::Explicit);
        (app, Self(canvases))
    }

    /// What a window shows now. GPUI is asked to draw it, so this can't be called while something else
    /// uses the app. `None` if there's no such window.
    pub fn paint(&self, window: AnyWindowHandle) -> Option<Picture> {
        let canvas = self.0.borrow().get(&window.window_id()).cloned()?;
        canvas.draw_now();
        canvas.take().map(Picture)
    }
}

pub struct Picture(RgbaImage);

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    /// Red, green and blue at a place.
    pub fn color(&self, x: u32, y: u32) -> [u8; 3] {
        let [red, green, blue, _] = self.0.get_pixel(x, y).0;
        [red, green, blue]
    }

    /// Only what's above this.
    #[must_use]
    pub fn top(mut self, height: u32) -> Self {
        let (width, all) = self.size();
        let height = height.clamp(1, all);
        Self(image::imageops::crop(&mut self.0, 0, 0, width, height).to_image())
    }

    /// The same with half as many pixels in each direction.
    #[must_use]
    pub fn half(&self) -> Self {
        let (width, height) = self.size();
        let (width, height) = ((width / 2).max(1), (height / 2).max(1));
        let filter = image::imageops::FilterType::Triangle;
        Self(image::imageops::resize(&self.0, width, height, filter))
    }

    pub fn png(&self) -> ImageResult<Vec<u8>> {
        let mut png = Cursor::new(Vec::new());
        self.0.write_to(&mut png, ImageFormat::Png)?;
        Ok(png.into_inner())
    }
}
