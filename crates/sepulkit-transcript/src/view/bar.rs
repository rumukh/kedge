//! What the scroll bar knows about the list. It isn't a part of the transcript, because the bar
//! asks while that's being drawn.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{component::scroll::ScrollbarHandle, *};

#[derive(Clone, Default)]
pub struct Bar(Rc<RefCell<BarState>>);

#[derive(Default)]
struct BarState {
    bounds: Bounds<Pixels>,
    position: f64,
    total: f64,
    /// The height of everything when the user began to move the bar. Heights that become known
    /// in the meantime would let it jump away from the mouse.
    dragged: Option<f64>,
    /// Where the user has moved it since the last picture. 0 is the start, and 1 is the end.
    wanted: Option<f64>,
}

impl Bar {
    pub fn update(&self, bounds: Bounds<Pixels>, position: f64, total: f64) {
        let mut state = self.0.borrow_mut();
        (state.bounds, state.position, state.total) = (bounds, position, total);
    }

    /// Where the user has moved it since the last time.
    pub fn take_wanted(&self) -> Option<f64> {
        self.0.borrow_mut().wanted.take()
    }
}

impl BarState {
    /// How far the view can move if everything is this high.
    fn range(&self, total: f64) -> f64 {
        (total - f64::from(f32::from(self.bounds.size.height))).max(1.0)
    }

    /// How high everything is for the bar.
    fn shown(&self) -> f64 {
        self.dragged.unwrap_or(self.total)
    }
}

impl ScrollbarHandle for Bar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().bounds
    }

    fn offset(&self) -> Point<Pixels> {
        let state = self.0.borrow();
        let share = state.position / state.range(state.total);
        point(px(0.0), px(-(share * state.range(state.shown())) as f32))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut state = self.0.borrow_mut();
        let share = -f64::from(f32::from(offset.y)) / state.range(state.shown());
        state.wanted = Some(share.clamp(0.0, 1.0));
    }

    fn content_size(&self) -> Size<Pixels> {
        let state = self.0.borrow();
        size(state.bounds.size.width, px(state.shown() as f32))
    }

    fn start_drag(&self) {
        let mut state = self.0.borrow_mut();
        state.dragged = Some(state.total);
    }

    fn end_drag(&self) {
        self.0.borrow_mut().dragged = None;
    }
}

#[cfg(test)]
mod tests {
    // Not everything, because GPUI's own `test` would replace the usual one.
    use gpui_kit::{Bounds, Point, component::scroll::ScrollbarHandle, point, px, size};

    use super::Bar;

    /// How high everything is becomes known while the user moves the bar.
    #[test]
    fn the_bar_stays_where_it_was_released() {
        let bar = Bar::default();
        let bounds = Bounds {
            origin: Point::default(),
            size: size(px(300.0), px(100.0)),
        };
        bar.update(bounds, 0.0, 1_100.0);
        bar.start_drag();
        bar.set_offset(point(px(0.0), px(-250.0)));
        assert_eq!(bar.take_wanted(), Some(0.25));
        bar.update(bounds, 500.0, 2_100.0);
        assert_eq!(bar.offset().y, px(-250.0));
        bar.set_offset(point(px(0.0), px(-500.0)));
        bar.end_drag();
        assert_eq!(bar.take_wanted(), Some(0.5));
        assert_eq!(bar.take_wanted(), None);
        assert_eq!(bar.offset().y, px(-500.0));
        assert_eq!(bar.content_size().height, px(2_100.0));
    }
}
