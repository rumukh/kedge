//! Paints what GPUI has laid out, pixel by pixel, as its shaders do on a graphics card.

use std::ops::Range;

use gpui_kit::{
    Bounds, Corners, Hsla, MonochromeSprite, PathCurve, PathPaint, PathTile, PolychromeSprite,
    PrimitiveBatch, Quad, Rgba, ScaledPixels, Scene, Shadow, TransformationMatrix, Underline,
};
use image::{Rgba as Pixel, RgbaImage};

use crate::{
    atlas::{Atlas, Tile},
    path::coverage,
};

/// Thin letters would be too light without this. GPUI does it, too.
const CONTRAST: f32 = 0.7;

pub fn paint(scene: &Scene, (width, height): (u32, u32), atlas: &Atlas) -> RgbaImage {
    let mut sheet = Sheet {
        width,
        height,
        image: RgbaImage::from_pixel(width, height, Pixel([255; 4])),
    };
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Shadows(range) => {
                scene.shadows[range].iter().for_each(|it| sheet.shadow(it));
            }
            PrimitiveBatch::Quads(range) => {
                scene.quads[range].iter().for_each(|it| sheet.quad(it));
            }
            PrimitiveBatch::Underlines(range) => {
                let underlines = scene.underlines[range].iter();
                underlines.for_each(|it| sheet.underline(it));
            }
            PrimitiveBatch::Paths(range) => {
                let (mut paints, mut curves, mut tiles) = (Vec::new(), Vec::new(), Vec::new());
                for path in &scene.paths[range] {
                    path.append_to(&mut paints, &mut curves, &mut tiles);
                }
                for tile in &tiles {
                    sheet.path(tile, &paints[tile.paint as usize], &curves);
                }
            }
            PrimitiveBatch::MonochromeSprites { range, .. } => {
                for sprite in &scene.monochrome_sprites[range] {
                    if let Some(tile) = atlas.tile(&sprite.tile) {
                        sheet.letter(sprite, &tile);
                    }
                }
            }
            PrimitiveBatch::PolychromeSprites { range, .. } => {
                for sprite in &scene.polychrome_sprites[range] {
                    if let Some(tile) = atlas.tile(&sprite.tile) {
                        sheet.picture(sprite, &tile);
                    }
                }
            }
            // The window says that it can't have these.
            PrimitiveBatch::SubpixelSprites { .. }
            | PrimitiveBatch::Surfaces(_)
            | PrimitiveBatch::NativeViews(_) => {}
        }
    }
    sheet.image
}

/// Left, top, right and bottom.
#[derive(Clone, Copy)]
struct Edges {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Edges {
    fn of(bounds: &Bounds<ScaledPixels>) -> Self {
        Self {
            left: bounds.left().0,
            top: bounds.top().0,
            right: bounds.right().0,
            bottom: bounds.bottom().0,
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn size(self) -> (f32, f32) {
        (self.right - self.left, self.bottom - self.top)
    }
}

/// How round the corners are, from the top left one clockwise.
#[derive(Clone, Copy)]
struct Radii([f32; 4]);

impl Radii {
    fn of(corners: &Corners<ScaledPixels>) -> Self {
        let Corners {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        } = *corners;
        Self([top_left, top_right, bottom_right, bottom_left].map(|it| it.0))
    }

    fn are_zero(self) -> bool {
        self.0 == [0.0; 4]
    }

    /// The same for something that's inside, at this distance.
    fn inside(self, border: f32) -> Self {
        Self(self.0.map(|radius| (radius - border).max(0.0)))
    }
}

/// How far a point is outside of a rectangle with round corners. It's negative inside.
fn distance((x, y): (f32, f32), edges: Edges, Radii(radii): Radii) -> f32 {
    let (width, height) = edges.size();
    let (across, down) = (x - edges.left - width / 2.0, y - edges.top - height / 2.0);
    let radius = match (across < 0.0, down < 0.0) {
        (true, true) => radii[0],
        (false, true) => radii[1],
        (false, false) => radii[2],
        (true, false) => radii[3],
    };
    let across = across.abs() - width / 2.0 + radius;
    let down = down.abs() - height / 2.0 + radius;
    if radius == 0.0 {
        return across.max(down);
    }
    across.max(0.0).hypot(down.max(0.0)) + across.max(down).min(0.0) - radius
}

fn share(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

/// The pixels whose middle is between the two. GPUI divides some shapes, and like this, none of them
/// belongs to two parts.
fn middles(start: f32, end: f32, most: u32) -> Range<u32> {
    let first = |edge: f32| ((edge - 0.5).ceil().max(0.0) as u32).min(most);
    first(start)..first(end)
}

struct Color {
    /// Red, green and blue, from 0 to 255.
    parts: [f32; 3],
    alpha: f32,
}

impl From<Hsla> for Color {
    fn from(color: Hsla) -> Self {
        let Rgba { r, g, b, a } = color.into();
        Self {
            parts: [r, g, b].map(|part| part * 255.0),
            alpha: a,
        }
    }
}

impl Color {
    /// How bright it is, from 0 to 1.
    fn brightness(&self) -> f32 {
        let [red, green, blue] = self.parts;
        (0.30 * red + 0.59 * green + 0.11 * blue) / 255.0
    }
}

struct Sheet {
    width: u32,
    height: u32,
    image: RgbaImage,
}

impl Sheet {
    fn columns(&self, edges: Edges) -> Range<u32> {
        middles(edges.left, edges.right, self.width)
    }

    fn rows(&self, edges: Edges) -> Range<u32> {
        middles(edges.top, edges.bottom, self.height)
    }

    /// Paints with a colour over what's there. `share` says how much of each pixel, by its middle.
    fn cover(&mut self, area: Edges, color: &Color, share: impl Fn(f32, f32) -> f32) {
        for y in self.rows(area) {
            for x in self.columns(area) {
                let share = share(x as f32 + 0.5, y as f32 + 0.5);
                self.blend(x, y, color.parts, color.alpha * share);
            }
        }
    }

    fn blend(&mut self, x: u32, y: u32, parts: [f32; 3], alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let pixel = self.image.get_pixel_mut(x, y);
        for (old, new) in pixel.0.iter_mut().zip(parts) {
            let mixed = f32::from(*old) * (1.0 - alpha) + new * alpha;
            *old = (mixed + 0.5) as u8;
        }
    }

    fn quad(&mut self, quad: &Quad) {
        let edges = Edges::of(&quad.bounds);
        let area = edges.intersect(Edges::of(&quad.content_mask.bounds));
        let radii = Radii::of(&quad.corner_radii);
        if let Some(color) = quad.background.as_solid() {
            let color = Color::from(color);
            match radii.are_zero() {
                true => self.cover(area, &color, |_, _| 1.0),
                false => self.cover(area, &color, |x, y| share(distance((x, y), edges, radii))),
            }
        }
        let widths = &quad.border_widths;
        let [left, top, right, bottom] =
            [widths.left, widths.top, widths.right, widths.bottom].map(|it| it.0);
        let widest = left.max(top).max(right).max(bottom);
        if widest <= 0.0 {
            return;
        }
        let inside = Edges {
            left: edges.left + left,
            top: edges.top + top,
            right: edges.right - right,
            bottom: edges.bottom - bottom,
        };
        let inside_radii = radii.inside(widest);
        self.cover(area, &quad.border_color.into(), |x, y| {
            let outer = share(distance((x, y), edges, radii));
            outer * (1.0 - share(distance((x, y), inside, inside_radii)))
        });
    }

    fn shadow(&mut self, shadow: &Shadow) {
        let edges = Edges::of(&shadow.bounds);
        let area = edges.intersect(Edges::of(&shadow.content_mask.bounds));
        let shape = Edges::of(&shadow.shape_bounds);
        let radii = Radii::of(&shadow.shape_corner_radii);
        let own = Radii::of(&shadow.corner_radii);
        let blur = shadow.blur_radius.0;
        let is_inset = shadow.inset.as_bool();
        self.cover(area, &shadow.color.into(), |x, y| {
            let strength = match blur > 0.0 {
                // How round it is can't be seen in something that's blurred.
                true => {
                    let along = |at: f32, start: f32, end: f32| {
                        let step =
                            |distance: f32| erf(distance / (blur * std::f32::consts::SQRT_2));
                        (step(at - start) - step(at - end)) / 2.0
                    };
                    along(x, shape.left, shape.right) * along(y, shape.top, shape.bottom)
                }
                false => share(distance((x, y), shape, radii)),
            };
            match is_inset {
                true => (1.0 - strength) * share(distance((x, y), edges, own)),
                false => strength,
            }
        });
    }

    /// A wavy one is straight here.
    fn underline(&mut self, underline: &Underline) {
        let mut edges = Edges::of(&underline.bounds);
        let thickness = underline.thickness.0;
        if underline.wavy.as_bool() {
            edges.top = ((edges.top + edges.bottom - thickness) / 2.0).round();
            edges.bottom = edges.top + thickness;
        }
        let area = edges.intersect(Edges::of(&underline.content_mask.bounds));
        self.cover(area, &underline.color.into(), |_, _| 1.0);
    }

    fn path(&mut self, tile: &PathTile, paint: &PathPaint, curves: &[PathCurve]) {
        let Some(color) = paint.color.as_solid() else {
            return;
        };
        let start = tile.curve_start as usize;
        let curves = &curves[start..start + tile.curve_count as usize];
        let edges = Edges {
            left: tile.top_left.x,
            top: tile.top_left.y,
            right: tile.bottom_right.x,
            bottom: tile.bottom_right.y,
        };
        let area = edges.intersect(Edges::of(&paint.content_mask.bounds));
        let is_even_odd = paint.even_odd.as_bool();
        self.cover(area, &color.into(), |x, y| {
            coverage(tile, curves, is_even_odd, (x, y))
        });
    }

    fn letter(&mut self, sprite: &MonochromeSprite, tile: &Tile) {
        let edges = Edges::of(&sprite.bounds);
        let color = Color::from(sprite.color);
        let contrast = CONTRAST * (4.0 * (0.75 - color.brightness())).clamp(0.0, 1.0);
        let place = Placed::new(edges, &sprite.transformation);
        let area = place.around;
        let area = area.intersect(Edges::of(&sprite.content_mask.bounds));
        self.cover(area, &color, |x, y| {
            let Some(place) = place.find(x, y) else {
                return 0.0;
            };
            let [alpha] = tile.sample::<1>(place);
            alpha * (contrast + 1.0) / (alpha * contrast + 1.0)
        });
    }

    fn picture(&mut self, sprite: &PolychromeSprite, tile: &Tile) {
        let edges = Edges::of(&sprite.bounds);
        let area = edges.intersect(Edges::of(&sprite.content_mask.bounds));
        let radii = Radii::of(&sprite.corner_radii);
        let place = Placed::new(edges, &TransformationMatrix::unit());
        for y in self.rows(area) {
            for x in self.columns(area) {
                let (at_x, at_y) = (x as f32 + 0.5, y as f32 + 0.5);
                let Some(place) = place.find(at_x, at_y) else {
                    continue;
                };
                let [blue, green, red, alpha] = tile.sample::<4>(place);
                let mut color = Color {
                    parts: [red, green, blue].map(|part| part * 255.0),
                    alpha: alpha * sprite.opacity,
                };
                if sprite.grayscale.as_bool() {
                    color.parts = [color.brightness() * 255.0; 3];
                }
                let share = match radii.are_zero() {
                    true => 1.0,
                    false => share(distance((at_x, at_y), edges, radii)),
                };
                self.blend(x, y, color.parts, color.alpha * share);
            }
        }
    }
}

/// Where a tile is on the sheet.
struct Placed {
    edges: Edges,
    /// The way back from the sheet: a matrix and a distance. `None` if it isn't turned.
    back: Option<([[f32; 2]; 2], [f32; 2])>,
    around: Edges,
}

impl Placed {
    fn new(edges: Edges, turned: &TransformationMatrix) -> Self {
        if *turned == TransformationMatrix::unit() {
            return Self {
                edges,
                back: None,
                around: edges,
            };
        }
        let [[a, b], [c, d]] = turned.rotation_scale;
        let [right, down] = turned.translation;
        let determinant = a * d - b * c;
        let back = [
            [d / determinant, -b / determinant],
            [-c / determinant, a / determinant],
        ];
        let corners = [
            (edges.left, edges.top),
            (edges.right, edges.top),
            (edges.left, edges.bottom),
            (edges.right, edges.bottom),
        ];
        let corners = corners.map(|(x, y)| (a * x + b * y + right, c * x + d * y + down));
        let least =
            |part: fn(&(f32, f32)) -> f32| corners.iter().map(part).fold(f32::INFINITY, f32::min);
        let most = |part: fn(&(f32, f32)) -> f32| {
            corners.iter().map(part).fold(f32::NEG_INFINITY, f32::max)
        };
        Self {
            edges,
            back: Some((back, [right, down])),
            around: Edges {
                left: least(|it| it.0),
                top: least(|it| it.1),
                right: most(|it| it.0),
                bottom: most(|it| it.1),
            },
        }
    }

    /// Where a point of the sheet is in the tile, from 0 to 1.
    fn find(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (x, y) = match self.back {
            None => (x, y),
            Some(([[a, b], [c, d]], [right, down])) => {
                let (x, y) = (x - right, y - down);
                (a * x + b * y, c * x + d * y)
            }
        };
        let (width, height) = self.edges.size();
        let place = ((x - self.edges.left) / width, (y - self.edges.top) / height);
        let is_inside = |part: f32| (0.0..=1.0).contains(&part);
        (is_inside(place.0) && is_inside(place.1)).then_some(place)
    }
}

impl Tile {
    /// What's at a place, from 0 to 1. Between pixels, it's a bit of each.
    fn sample<const PARTS: usize>(&self, (x, y): (f32, f32)) -> [f32; PARTS] {
        let x = (x * self.width as f32 - 0.5).clamp(0.0, (self.width.max(1) - 1) as f32);
        let y = (y * self.height as f32 - 0.5).clamp(0.0, (self.height.max(1) - 1) as f32);
        let (left, top) = (x as usize, y as usize);
        let (more_x, more_y) = (x - left as f32, y - top as f32);
        let mut sample = [0.0; PARTS];
        for (column, row, share) in [
            (left, top, (1.0 - more_x) * (1.0 - more_y)),
            (left + 1, top, more_x * (1.0 - more_y)),
            (left, top + 1, (1.0 - more_x) * more_y),
            (left + 1, top + 1, more_x * more_y),
        ] {
            if share <= 0.0 {
                continue;
            }
            let start = (row * self.width + column) * PARTS;
            let pixel = self.bytes.get(start..start + PARTS).unwrap_or_default();
            for (sum, byte) in sample.iter_mut().zip(pixel) {
                *sum += f32::from(*byte) / 255.0 * share;
            }
        }
        sample
    }
}

/// The error function, as far as anybody can see. It's from Abramowitz and Stegun, 7.1.27.
fn erf(x: f32) -> f32 {
    let least = x.abs();
    let sum =
        1.0 + least * (0.278_393 + least * (0.230_389 + least * (0.000_972 + least * 0.078_108)));
    (1.0 - sum.powi(-4)).copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: Edges = Edges {
        left: 0.0,
        top: 0.0,
        right: 10.0,
        bottom: 10.0,
    };

    #[test]
    fn corners_are_round() {
        let sharp = Radii([0.0; 4]);
        let round = Radii([5.0, 0.0, 0.0, 0.0]);
        assert_eq!(distance((5.0, 5.0), SQUARE, sharp), -5.0);
        assert_eq!(distance((0.5, 0.5), SQUARE, sharp), -0.5);
        assert!(distance((0.5, 0.5), SQUARE, round) > 1.0);
        assert_eq!(distance((9.5, 0.5), SQUARE, round), -0.5);
        assert_eq!((share(-1.0), share(0.0), share(1.0)), (1.0, 0.5, 0.0));
    }

    #[test]
    fn a_tile_can_be_smaller_or_turned() {
        let tile = Tile {
            width: 2,
            height: 2,
            bytes: vec![0, 255, 0, 255],
        };
        assert_eq!(tile.sample::<1>((0.25, 0.25)), [0.0]);
        assert_eq!(tile.sample::<1>((0.75, 0.25)), [1.0]);
        assert_eq!(tile.sample::<1>((0.5, 0.5)), [0.5]);

        let straight = Placed::new(SQUARE, &TransformationMatrix::unit());
        assert_eq!(straight.find(2.5, 5.0), Some((0.25, 0.5)));
        assert_eq!(straight.find(-1.0, 5.0), None);
        // A quarter of a turn around the top left corner, and back into the picture.
        let turned = TransformationMatrix {
            rotation_scale: [[0.0, -1.0], [1.0, 0.0]],
            translation: [10.0, 0.0],
        };
        let turned = Placed::new(SQUARE, &turned);
        assert_eq!(turned.find(2.5, 1.0), Some((0.1, 0.75)));
        assert_eq!((turned.around.left, turned.around.right), (0.0, 10.0));
    }

    #[test]
    fn no_pixel_belongs_to_two_parts() {
        assert_eq!((middles(0.0, 3.0, 9), middles(3.0, 5.0, 9)), (0..3, 3..5));
        assert_eq!((middles(0.0, 2.6, 9), middles(2.6, 5.4, 9)), (0..3, 3..5));
        assert_eq!((middles(-4.0, 2.0, 9), middles(8.0, 20.0, 9)), (0..2, 8..9));
    }

    #[test]
    fn a_shadow_gets_weaker() {
        assert!(erf(0.0).abs() < 0.001 && (erf(1.0) - 0.8427).abs() < 0.001);
        assert!((erf(-1.0) + 0.8427).abs() < 0.001 && erf(5.0) > 0.999);
    }
}
