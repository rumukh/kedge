//! The list of rows as an element of GPUI: it asks the transcript for the rows that are visible,
//! draws them, and tells it what the mouse does.

use gpui_kit::*;

use super::Transcript;

pub struct List {
    transcript: Entity<Transcript>,
}

impl List {
    pub fn new(transcript: Entity<Transcript>) -> Self {
        Self { transcript }
    }
}

pub struct Prepared {
    rows: Vec<AnyElement>,
    hitbox: Hitbox,
}

impl Element for List {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        Some("rows".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        let rows = self
            .transcript
            .update(cx, |transcript, cx| transcript.lay_out(bounds, window, cx));
        let mask = Some(ContentMask { bounds });
        let rows = window.with_content_mask(mask, |window| {
            let rows = rows.into_iter().map(|(mut row, origin)| {
                row.prepaint_at(origin, window, cx);
                row
            });
            rows.collect()
        });
        self.transcript
            .update(cx, |transcript, cx| transcript.laid_out(window, cx));
        Prepared {
            rows,
            hitbox: window.insert_hitbox(bounds, HitboxBehavior::Normal),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        // What's registered first hears last, so rows and their buttons come before this.
        self.listen(&prepared.hitbox, window);
        let mask = Some(ContentMask { bounds });
        window.with_content_mask(mask, |window| {
            for row in &mut prepared.rows {
                row.paint(window, cx);
            }
        });
        if self.transcript.read(cx).is_on_link() {
            window.set_cursor_style(CursorStyle::PointingHand, &prepared.hitbox);
        }
    }
}

impl List {
    fn listen(&self, hitbox: &Hitbox, window: &mut Window) {
        let (transcript, area) = (self.transcript.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            let is_ours = phase.bubble() && event.button == MouseButton::Left;
            if is_ours && area.is_hovered(window) {
                transcript.update(cx, |transcript, cx| {
                    transcript.mouse_down(event, window, cx)
                });
            }
        });
        let (transcript, area) = (self.transcript.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                let is_here = area.is_hovered(window);
                transcript.update(cx, |transcript, cx| {
                    transcript.mouse_move(event, is_here, cx)
                });
            }
        });
        let transcript = self.transcript.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() && event.button == MouseButton::Left {
                transcript.update(cx, |transcript, cx| transcript.mouse_up(event, cx));
            }
        });
        let (transcript, area) = (self.transcript.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase.bubble() && area.should_handle_scroll(window) {
                let line = transcript.read(cx).line();
                let distance = event.delta.pixel_delta(line).y;
                transcript.update(cx, |transcript, cx| transcript.scroll_by(-distance, cx));
                cx.stop_propagation();
            }
        });
    }
}
