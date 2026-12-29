//! The icons on the chips. They're part of the program, so that nobody has to load them.

use gpui_kit::{App, Bounds, Hsla, Pixels, TransformationMatrix, Window};

#[derive(Clone, Copy, Debug)]
pub enum Icon {
    File,
    Image,
    Session,
    Pasted,
}

pub const SIZE: f32 = 14.;

/// `$path` is drawn with a thin line. GPUI only looks at how much of each pixel is covered.
macro_rules! icon {
    ($path:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" "##,
            r##"stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">"##,
            r##"<path d=""##,
            $path,
            r##""/></svg>"##
        )
    };
}

impl Icon {
    fn name(self) -> &'static str {
        match self {
            Self::File => "sepulkit-editor/file.svg",
            Self::Image => "sepulkit-editor/image.svg",
            Self::Session => "sepulkit-editor/session.svg",
            Self::Pasted => "sepulkit-editor/pasted.svg",
        }
    }

    fn content(self) -> &'static str {
        match self {
            Self::File => icon!("M4 1.8h5l3.2 3.2v9.2H4z M8.8 1.8v3.4h3.4"),
            Self::Image => icon!(
                "M2.2 3h11.6v10H2.2z M2.6 11.6l3.6-3.2 2.8 2.4 1.8-1.5 2.8 2.2 \
                 M5.6 6.1a.6.6 0 1 0 .01 0"
            ),
            Self::Session => icon!("M2.2 3h11.6v8H7.6L4.6 13.6V11H2.2z"),
            Self::Pasted => icon!("M3 3.5h10 M3 6.5h10 M3 9.5h10 M3 12.5h6"),
        }
    }

    pub fn paint(self, area: Bounds<Pixels>, color: Hsla, window: &mut Window, cx: &App) {
        let name = self.name().into();
        let content = Some(self.content().as_bytes());
        // Without its icon, a chip still says what it is.
        let _ = window.paint_svg(
            area,
            name,
            content,
            TransformationMatrix::default(),
            color,
            cx,
        );
    }
}
