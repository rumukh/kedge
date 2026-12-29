//! Connects gpui-kit's scroll bar with the text, which counts in rows.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{Bounds, Pixels, Point, Size, component::scroll::ScrollbarHandle, point, px, size};

use super::Editor;

#[derive(Clone, Default)]
pub struct ScrollBar(Rc<State>);

#[derive(Default)]
struct State {
    view: Cell<Bounds<Pixels>>,
    above: Cell<Pixels>,
    total: Cell<Pixels>,
    /// Where the user has dragged it to.
    wanted: Cell<Option<Pixels>>,
}

impl ScrollbarHandle for ScrollBar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.view.get()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), -self.0.above.get())
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.above.set(-offset.y);
        self.0.wanted.set(Some(-offset.y));
    }

    fn content_size(&self) -> Size<Pixels> {
        size(self.0.view.get().size.width, self.0.total.get())
    }
}

impl Editor {
    /// Goes to where the user has dragged the scroll bar.
    pub(super) fn apply_scroll_bar(&mut self) {
        if let Some(above) = self.scroll_bar.0.wanted.take() {
            let rows = above / self.field.shaper().row_height();
            self.field.scroll_to(rows);
        }
    }

    pub(super) fn update_scroll_bar(&mut self, view: Bounds<Pixels>) {
        self.scroll_bar.0.view.set(view);
        self.update_extent();
    }

    pub(super) fn update_extent(&mut self) {
        let (above, total) = self.field.extent();
        let row_height = self.field.shaper().row_height();
        let state = &self.scroll_bar.0;
        state.above.set(row_height * above);
        // The space around the text belongs to it.
        state
            .total
            .set(row_height * total + super::paint::MARGIN_Y * 2.);
    }
}
