//! Sizes and colours, as everywhere in the window.

use gpui_kit::{App, Hsla, Pixels, component::ActiveTheme as _, px};

pub trait Look {
    /// A distance that grows with the text.
    fn space(&self, factor: f32) -> Pixels;
    fn small(&self) -> Pixels;
    fn quiet(&self) -> Hsla;
}

impl Look for App {
    fn space(&self, factor: f32) -> Pixels {
        px((f32::from(self.theme().font_size) * factor).round())
    }

    fn small(&self) -> Pixels {
        px((f32::from(self.theme().font_size) * 0.9 * 2.0).round() / 2.0)
    }

    fn quiet(&self) -> Hsla {
        self.theme().muted_foreground
    }
}
