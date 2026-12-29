//! A QR code in the window.

use std::{ops::Range, rc::Rc};

use gpui_kit::{
    App, Bounds, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, base::TestSupportExt as _,
    black, canvas, div, fill, point, px, size, white,
};
use sepulkit_link::remote::invitation::Squares;

/// A camera needs so many light squares around it.
const EDGE: i32 = 4;

/// It's made once, and shown as often as the window needs it.
#[derive(Clone)]
pub struct Shape {
    /// How many squares are beside each other, with those around it.
    side: i32,
    /// The dark ones that touch each other in a line, and in which one that is.
    runs: Rc<[(i32, Range<i32>)]>,
}

impl Shape {
    pub fn new(squares: &Squares) -> Self {
        let mut runs = Vec::new();
        for y in 0..squares.side() {
            let mut x = 0;
            while x < squares.side() {
                let start = x;
                while squares.is_dark(x, y) {
                    x += 1;
                }
                if x > start {
                    runs.push((y + EDGE, start + EDGE..x + EDGE));
                }
                x += 1;
            }
        }
        Self {
            side: squares.side() + 2 * EDGE,
            runs: runs.into(),
        }
    }

    /// Dark on light in every theme, because many cameras need that. It's a bit smaller than `most`, so
    /// that each square has the same number of pixels.
    pub fn show(
        &self,
        most: Pixels,
        label: impl Into<SharedString>,
        window: &Window,
    ) -> impl IntoElement {
        let scale = window.scale_factor();
        let pixels = (f32::from(most) * scale / self.side as f32).floor();
        let one = px(pixels.max(1.0) / scale);
        let whole = one * self.side as f32;
        let shape = self.clone();
        let paint = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut App| {
            shape.paint(bounds, one, window);
        };
        div()
            .id("squares")
            .test_support()
            .role(Role::Image)
            .aria_label(label)
            .flex_none()
            .size(whole)
            .child(canvas(|_, _, _| (), paint).size_full())
    }

    fn paint(&self, bounds: Bounds<Pixels>, one: Pixels, window: &mut Window) {
        let start = window.pixel_snap_point(bounds.origin);
        let area = |x: &Range<i32>, y: &Range<i32>| Bounds {
            origin: start + point(one * x.start as f32, one * y.start as f32),
            size: size(
                one * (x.end - x.start) as f32,
                one * (y.end - y.start) as f32,
            ),
        };
        let all = 0..self.side;
        window.paint_quad(fill(area(&all, &all), white()));
        window.paint_layer(|window| {
            for (y, x) in &*self.runs {
                window.paint_quad(fill(area(x, &(*y..*y + 1)), black()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::remote::{code::Code, invitation::Invitation};

    use super::*;

    #[test]
    fn every_dark_square_is_in_one_line() {
        let address = "192.168.1.20".parse().unwrap();
        let invitation = Invitation::new(Code::random().unwrap(), [address]);
        let squares = invitation.squares().unwrap();
        let shape = Shape::new(&squares);
        assert_eq!(shape.side, squares.side() + 8);
        let is_dark = |x: i32, y: i32| {
            let mut runs = shape.runs.iter();
            runs.any(|(line, run)| *line == y && run.contains(&x))
        };
        for y in 0..shape.side {
            for x in 0..shape.side {
                assert_eq!(is_dark(x, y), squares.is_dark(x - EDGE, y - EDGE));
            }
        }
        // Otherwise, there could be fine lines between them.
        for pair in shape.runs.windows(2) {
            assert!(pair[0].0 < pair[1].0 || pair[0].1.end < pair[1].1.start);
        }
    }
}
