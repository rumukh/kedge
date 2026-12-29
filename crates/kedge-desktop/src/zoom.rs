//! How large an image is in the viewer, and which part of it is visible.
//!
//! Everything here is in pixels of the screen, and points start at the top left of the place for the
//! image. So an image is sharp if one of its pixels takes one of those.

/// Larger than this, there's nothing more to see. A tiny image gets larger, if that's how it fits.
const LARGEST: f32 = 16.0;

/// One step with a key or a button.
pub const STEP: f32 = 1.25;

/// An image, and the place where it's shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    /// The image in its own pixels.
    pub image: (f32, f32),
    pub place: (f32, f32),
    /// What stays free on each side if all of the image is visible.
    pub edge: (f32, f32),
    /// How many pixels of the screen one of the window has.
    pub scale: f32,
}

impl Stage {
    /// The largest size at which all of the image is visible. A small image isn't larger than it is
    /// in the conversation.
    fn fitting(&self) -> f32 {
        let side = |image: f32, place: f32, edge: f32| (place - edge * 2.0).max(1.0) / image;
        let wide = side(self.image.0, self.place.0, self.edge.0);
        let high = side(self.image.1, self.place.1, self.edge.1);
        wide.min(high).min(self.scale)
    }
}

/// Where the image is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Shown {
    pub fn contains(&self, at: (f32, f32)) -> bool {
        let is_in = |at: f32, start: f32, length: f32| (start..start + length).contains(&at);
        is_in(at.0, self.x, self.width) && is_in(at.1, self.y, self.height)
    }
}

/// What the user has chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    /// How many pixels of the screen one of the image has. Without it, all of the image is visible,
    /// also when the window gets another size.
    factor: Option<f32>,
    /// What's in the middle of the place, from 0 to 1.
    middle: (f32, f32),
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            factor: None,
            middle: (0.5, 0.5),
        }
    }
}

impl Zoom {
    pub fn factor(&self, stage: &Stage) -> f32 {
        self.factor.unwrap_or_else(|| stage.fitting())
    }

    /// Whether all of the image is visible, whatever happens to the window.
    pub fn is_fitting(&self) -> bool {
        self.factor.is_none()
    }

    pub fn shown(&self, stage: &Stage) -> Shown {
        let factor = self.factor(stage);
        let side = |image: f32, place: f32, middle: f32| {
            let length = (image * factor).round().max(1.0);
            let start = match length <= place {
                true => (place - length) / 2.0,
                // There's never a gap on one side while something is hidden on the other one.
                false => (place / 2.0 - middle * length).clamp(place - length, 0.0),
            };
            (start.round(), length)
        };
        let (x, width) = side(stage.image.0, stage.place.0, self.middle.0);
        let (y, height) = side(stage.image.1, stage.place.1, self.middle.1);
        Shown {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether some of the image is hidden, to the sides and up or down.
    pub fn hides(&self, stage: &Stage) -> (bool, bool) {
        let shown = self.shown(stage);
        (shown.width > stage.place.0, shown.height > stage.place.1)
    }

    /// What's at this point stays there.
    pub fn zoom_to(&mut self, factor: f32, at: (f32, f32), stage: &Stage) {
        let fitting = stage.fitting();
        let factor = factor.clamp(fitting.min(1.0), fitting.max(LARGEST));
        if (factor / fitting - 1.0).abs() < 0.01 {
            *self = Self::default();
            return;
        }
        let before = self.shown(stage);
        let middle = |at: f32, start: f32, length: f32, image: f32, place: f32| {
            let point = ((at - start) / length).clamp(0.0, 1.0);
            point + (place / 2.0 - at) / (image * factor)
        };
        let (image, place) = (stage.image, stage.place);
        self.middle = (
            middle(at.0, before.x, before.width, image.0, place.0),
            middle(at.1, before.y, before.height, image.1, place.1),
        );
        self.factor = Some(factor);
        self.settle(stage);
    }

    pub fn zoom_by(&mut self, by: f32, at: (f32, f32), stage: &Stage) {
        self.zoom_to(self.factor(stage) * by, at, stage);
    }

    /// From all of the image to all of its pixels, or back.
    pub fn toggle(&mut self, at: (f32, f32), stage: &Stage) {
        let is_exact = (stage.fitting() - 1.0).abs() < 0.01;
        match self.is_fitting() {
            true => self.zoom_to(if is_exact { 2.0 } else { 1.0 }, at, stage),
            false => *self = Self::default(),
        }
    }

    /// Moves the image by so much, as far as that shows something new.
    pub fn pan(&mut self, by: (f32, f32), stage: &Stage) {
        let shown = self.shown(stage);
        self.middle.0 -= by.0 / shown.width;
        self.middle.1 -= by.1 / shown.height;
        self.settle(stage);
    }

    /// Forgets what the edges of the image didn't allow. Otherwise, the way back would start with
    /// nothing happening.
    fn settle(&mut self, stage: &Stage) {
        let shown = self.shown(stage);
        let middle = |middle: f32, length: f32, place: f32| {
            let half = place / 2.0 / length;
            match length <= place {
                true => 0.5,
                false => middle.clamp(half, 1.0 - half),
            }
        };
        self.middle = (
            middle(self.middle.0, shown.width, stage.place.0),
            middle(self.middle.1, shown.height, stage.place.1),
        );
    }
}

/// How much larger the image gets when the user turns the wheel by so many lines.
pub fn of_wheel(lines: f32) -> f32 {
    /// Windows makes so many of one step.
    const LINES: f32 = 3.0;
    STEP.powf((lines / LINES).clamp(-2.0, 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(width: f32, height: f32) -> Stage {
        Stage {
            image: (width, height),
            place: (1_000.0, 600.0),
            edge: (50.0, 0.0),
            scale: 1.5,
        }
    }

    fn shown(zoom: &Zoom, stage: &Stage) -> (f32, f32, f32, f32) {
        let Shown {
            x,
            y,
            width,
            height,
        } = zoom.shown(stage);
        (x, y, width, height)
    }

    #[test]
    fn all_of_it_is_visible_at_first() {
        let zoom = Zoom::default();
        for ((width, height), expected) in [
            ((1_800.0, 900.0), (50.0, 75.0, 900.0, 450.0)),
            ((600.0, 1_200.0), (350.0, 0.0, 300.0, 600.0)),
            // This one is as large as in the conversation, and not larger.
            ((100.0, 100.0), (425.0, 225.0, 150.0, 150.0)),
            // A line can still be seen.
            ((90_000.0, 10.0), (50.0, 300.0, 900.0, 1.0)),
        ] {
            let stage = stage(width, height);
            assert_eq!(shown(&zoom, &stage), expected);
            assert_eq!(zoom.hides(&stage), (false, false));
        }
        // The window has just been opened, or there's hardly anything of it.
        let tiny = Stage {
            place: (10.0, 0.0),
            ..stage(1_800.0, 900.0)
        };
        assert!(zoom.shown(&tiny).width >= 1.0);
    }

    #[test]
    fn what_is_below_the_mouse_stays_there() {
        let stage = stage(1_800.0, 900.0);
        let mut zoom = Zoom::default();
        let at = (400.0, 200.0);
        let point = |zoom: &Zoom| {
            let shown = zoom.shown(&stage);
            let x = (at.0 - shown.x) / shown.width * 1_800.0;
            (x, (at.1 - shown.y) / shown.height * 900.0)
        };
        let before = point(&zoom);
        // Until the image fills all of the place, it's in the middle of it.
        zoom.zoom_to(1.0, at, &stage);
        let mut last = point(&zoom);
        assert!((last.0 - before.0).abs() < 1.0, "{last:?} {before:?}");
        for _ in 0..8 {
            zoom.zoom_by(STEP, at, &stage);
            let now = point(&zoom);
            assert!((now.0 - last.0).abs() < 1.0, "{now:?} {last:?}");
            assert!((now.1 - last.1).abs() < 1.0, "{now:?} {last:?}");
            last = now;
        }
        assert_eq!(zoom.hides(&stage), (true, true));
        // There's an end on both sides, and at one of them, all of it is visible again.
        for _ in 0..20 {
            zoom.zoom_by(STEP, at, &stage);
        }
        assert_eq!(zoom.factor(&stage), LARGEST);
        for _ in 0..40 {
            zoom.zoom_by(1.0 / STEP, at, &stage);
        }
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn a_large_image_can_be_moved_up_to_its_edges() {
        let stage = stage(2_000.0, 500.0);
        let mut zoom = Zoom::default();
        zoom.toggle((500.0, 300.0), &stage);
        assert_eq!(shown(&zoom, &stage), (-500.0, 50.0, 2_000.0, 500.0));
        zoom.pan((100.0, 100.0), &stage);
        assert_eq!(shown(&zoom, &stage), (-400.0, 50.0, 2_000.0, 500.0));
        zoom.pan((9_000.0, 0.0), &stage);
        assert_eq!(shown(&zoom, &stage), (0.0, 50.0, 2_000.0, 500.0));
        // It moves back at once, and not only after the same way.
        zoom.pan((-10.0, 0.0), &stage);
        assert_eq!(shown(&zoom, &stage), (-10.0, 50.0, 2_000.0, 500.0));
        zoom.pan((-9_000.0, 0.0), &stage);
        assert_eq!(shown(&zoom, &stage), (-1_000.0, 50.0, 2_000.0, 500.0));
        zoom.toggle((0.0, 0.0), &stage);
        assert_eq!(zoom, Zoom::default());
        // Nothing moves if all of it is visible.
        zoom.pan((30.0, 30.0), &stage);
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn there_is_always_something_to_toggle() {
        let exact = Stage {
            scale: 1.0,
            ..stage(100.0, 100.0)
        };
        let mut zoom = Zoom::default();
        assert_eq!(zoom.factor(&exact), 1.0);
        zoom.toggle((0.0, 0.0), &exact);
        assert_eq!(zoom.factor(&exact), 2.0);
        // An image that's smaller than one of its pixels on the screen can still get to that.
        let small = stage(100.0, 100.0);
        let mut zoom = Zoom::default();
        assert_eq!(zoom.factor(&small), 1.5);
        zoom.toggle((0.0, 0.0), &small);
        assert_eq!(zoom.factor(&small), 1.0);
    }

    #[test]
    fn a_step_of_the_wheel_is_a_step() {
        assert_eq!(of_wheel(3.0), STEP);
        assert_eq!(of_wheel(-3.0), 1.0 / STEP);
        assert_eq!(of_wheel(0.0), 1.0);
        // Some people have set it to a whole page.
        assert_eq!(of_wheel(60.0), STEP * STEP);
    }
}
