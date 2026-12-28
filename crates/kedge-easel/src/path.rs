//! How much of a pixel is inside of a path.
//!
//! GPUI has divided the path into tiles for a graphics card. Each has the curves that go through it,
//! and a number for everything to the left of it. This is what its shader does with that, adapted from
//! `fs_path_tile` in `gpui_renderer_wgpu` 0.3 (Apache-2.0), which has its idea from Slug:
//!
//! > Copyright (c) 2017 Eric Lengyel. Licensed under the MIT license.

use gpui_kit::{PathCurve, PathTile};

/// How often the path goes around a pixel, seen to the left and to the top. An edge that's within
/// half a pixel counts in part, and the nearer it is, the more that direction counts.
#[derive(Default)]
struct Winding {
    left: f32,
    up: f32,
    left_weight: f32,
    up_weight: f32,
}

/// `middle` is the one of the pixel.
pub fn coverage(
    tile: &PathTile,
    curves: &[PathCurve],
    is_even_odd: bool,
    middle: (f32, f32),
) -> f32 {
    let (x, y) = middle;
    let mut winding = Winding {
        left: tile.backdrop as f32,
        up: tile.backdrop as f32,
        ..Default::default()
    };
    // They're sorted by where they start.
    let near = curves
        .iter()
        .take_while(|curve| curve.p0.x.min(curve.p1.x) < x + 0.5);
    for curve in near.filter(|curve| curve.p0.y < y + 0.5) {
        winding.add(curve, middle);
        winding.correct((curve.p0.x, curve.p0.y), curve.sign, tile, middle);
        winding.correct((curve.p1.x, curve.p1.y), -curve.sign, tile, middle);
    }
    let Winding {
        left,
        up,
        left_weight,
        up_weight,
    } = winding;
    let weighted = (left * left_weight + up * up_weight).abs();
    let weighted = weighted / (left_weight + up_weight).max(1.0 / 65_536.0);
    let coverage = weighted.max(left.abs().min(up.abs()));
    match is_even_odd {
        true => 1.0 - (1.0 - (coverage * 0.5).fract() * 2.0).abs(),
        false => coverage.clamp(0.0, 1.0),
    }
}

/// Solves `a·t² + b·t + c = 0` for a curve that only goes in one direction.
fn root(a: f32, b: f32, c: f32, direction: f32) -> f32 {
    let discriminant = (b * b - 4.0 * a * c).max(0.0);
    let denominator = b + direction * discriminant.sqrt();
    match denominator == 0.0 {
        true => 0.0,
        false => (-2.0 * c / denominator).clamp(0.0, 1.0),
    }
}

impl Winding {
    fn add(&mut self, curve: &PathCurve, (x, y): (f32, f32)) {
        let (start, end) = (curve.p0, curve.p1);
        let nearness = |distance: f32| (1.0 - 2.0 * distance.abs()).clamp(0.0, 1.0);
        if start.y <= y && y < end.y {
            if start.x.max(end.x) <= x - 0.5 {
                self.left += curve.sign;
            } else {
                let t = root(curve.a.y, curve.b.y, start.y - y, 1.0);
                let distance = x - ((curve.a.x * t + curve.b.x) * t + start.x);
                self.left += curve.sign * (distance + 0.5).clamp(0.0, 1.0);
                self.left_weight = self.left_weight.max(nearness(distance));
            }
        }
        if start.x.min(end.x) <= x && x < start.x.max(end.x) {
            let direction = if end.x > start.x { 1.0 } else { -1.0 };
            if end.y <= y - 0.5 {
                self.up -= curve.sign * direction;
            } else if start.y < y + 0.5 {
                let t = root(curve.a.x, curve.b.x, start.x - x, direction);
                let distance = y - ((curve.a.y * t + curve.b.y) * t + start.y);
                self.up -= curve.sign * direction * (distance + 0.5).clamp(0.0, 1.0);
                self.up_weight = self.up_weight.max(nearness(distance));
            }
        }
    }

    /// The number for everything to the left is about one corner of the tile. Where a curve of the
    /// tile starts or ends, others that aren't in here do that, too.
    fn correct(&mut self, end: (f32, f32), step: f32, tile: &PathTile, (x, y): (f32, f32)) {
        let corner = tile.reference;
        if end.0 <= corner.x {
            let is_above = |line: f32| f32::from(u8::from(end.1 <= line));
            self.left -= step * (is_above(y) - is_above(corner.y));
        }
        if end.1 <= corner.y && end.0 <= x {
            self.up += step;
        }
    }
}
