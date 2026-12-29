//! Made-up images for tests, pictures and measurements: landscapes, windows of apps, and drawings on
//! nothing.

#![allow(dead_code)]

use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};

type Color = [u8; 4];

/// The content of a PNG with a landscape. Each number has another one.
pub fn landscape(number: usize, width: u32, height: u32) -> Vec<u8> {
    const SKIES: [(Color, Color); 4] = [
        ([46, 97, 168, 255], [246, 206, 160, 255]),
        ([28, 34, 74, 255], [214, 110, 104, 255]),
        ([92, 160, 206, 255], [226, 240, 244, 255]),
        ([70, 60, 110, 255], [240, 170, 120, 255]),
    ];
    let (top, bottom) = SKIES[number % SKIES.len()];
    let (wide, high) = (width as f32, height as f32);
    let sun = (wide * (0.2 + 0.13 * (number % 5) as f32), high * 0.42);
    let picture = RgbaImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let mut color = mix(top, bottom, y / (high * 0.7));
        if (x - sun.0).hypot(y - sun.1) < high * 0.09 {
            color = [255, 236, 190, 255];
        }
        for (depth, shade) in [(0.62, 0.62), (0.74, 0.42), (0.86, 0.24)] {
            let wave = (x / wide * 7.0 * (1.4 - depth) * 2.0 + number as f32 + depth * 9.0).sin();
            if y > high * (depth + wave * 0.07) {
                color = mix([18, 40, 44, 255], bottom, shade);
            }
        }
        Rgba(color)
    });
    png(&picture)
}

/// The same with a window of an app.
pub fn window(number: usize, width: u32, height: u32) -> Vec<u8> {
    let mut picture = RgbaImage::from_pixel(width, height, Rgba([250, 250, 252, 255]));
    let (bar, side) = (height / 14, width / 5);
    fill(&mut picture, (0, 0, width, bar), [58, 66, 86, 255]);
    fill(
        &mut picture,
        (0, bar, side, height - bar),
        [232, 235, 242, 255],
    );
    let line = height / 26;
    for row in 0..11 {
        let top = bar + line + row * line * 2;
        let long = side * (50 + (row * 37 + number as u32 * 23) % 40) / 100;
        let is_chosen = row == number as u32 % 11;
        let color = if is_chosen {
            [70, 110, 220, 255]
        } else {
            [170, 178, 194, 255]
        };
        fill(&mut picture, (side / 12, top, long, line), color);
        let long = (width - side) * (40 + (row * 29 + number as u32 * 31) % 50) / 100;
        fill(
            &mut picture,
            (side + side / 6, top, long, line),
            [205, 210, 220, 255],
        );
    }
    png(&picture)
}

/// The same with a black circle and a bar on nothing.
pub fn drawing(width: u32, height: u32) -> Vec<u8> {
    let (wide, high) = (width as f32, height as f32);
    let picture = RgbaImage::from_fn(width, height, |x, y| {
        let distance = (x as f32 - wide * 0.3).hypot(y as f32 - high * 0.5) / (high * 0.32);
        let is_bar = (0.45..0.55).contains(&(y as f32 / high)) && x as f32 > wide * 0.5;
        let is_ink = (0.72..1.0).contains(&distance) || is_bar;
        Rgba([20, 22, 30, if is_ink { 255 } else { 0 }])
    });
    png(&picture)
}

fn fill(picture: &mut RgbaImage, (left, top, width, height): (u32, u32, u32, u32), color: Color) {
    let (right, bottom) = (left + width, top + height);
    for y in top..bottom.min(picture.height()) {
        for x in left..right.min(picture.width()) {
            picture.put_pixel(x, y, Rgba(color));
        }
    }
}

fn mix(one: Color, other: Color, share: f32) -> Color {
    let share = share.clamp(0.0, 1.0);
    let mix = |index: usize| {
        (f32::from(one[index]) * (1.0 - share) + f32::from(other[index]) * share) as u8
    };
    [mix(0), mix(1), mix(2), mix(3)]
}

fn png(picture: &RgbaImage) -> Vec<u8> {
    let mut content = Cursor::new(Vec::new());
    picture.write_to(&mut content, ImageFormat::Png).unwrap();
    content.into_inner()
}
