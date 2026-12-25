//! Lets GPUI reuse the picture of a view whose height depends on its content.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{prelude::*, *};

/// The height a view had in its last layout.
///
/// GPUI reuses a view only if its size is known without asking the view. So the view records its
/// height when it is laid out, and whoever embeds it passes that height along.
///
/// The height is also used when the view has changed, because most changes don't affect it and a
/// view that is measured first is laid out twice. When it was wrong, the view is drawn once with
/// the old height and corrected in the next frame.
#[derive(Clone, Default)]
pub struct KnownHeight(Rc<Cell<Option<Pixels>>>);

impl KnownHeight {
    /// Call this when the view's width has changed, which can change the height a lot.
    pub fn forget(&self) {
        self.0.set(None);
    }

    /// Wraps the content of the view that `cx` belongs to, to record its height.
    pub fn record<V: 'static>(&self, content: impl IntoElement, cx: &Context<V>) -> Div {
        let (height, view) = (self.0.clone(), cx.entity_id());
        div().relative().w_full().child(content).child(
            canvas(
                move |bounds, window, _| {
                    let measured = bounds.size.height;
                    let assumed = height.replace(Some(measured));
                    if assumed.is_some_and(|assumed| assumed != measured) {
                        window.on_next_frame(move |_, cx| cx.notify(view));
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full(),
        )
    }

    /// Embeds the view, reusing its last picture if it hasn't changed, moved or been resized.
    pub fn embed<V: Render>(&self, view: Entity<V>) -> AnyElement {
        match self.0.get() {
            Some(height) => {
                let style = StyleRefinement::default().w_full().h(height);
                view.cached(style).into_any_element()
            }
            None => view.into_any_element(),
        }
    }
}
