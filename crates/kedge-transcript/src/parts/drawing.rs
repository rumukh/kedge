//! Shapes that an extension draws, for example a chart.
//!
//! Its numbers can be anything, so they're checked here once. After that, nothing in a drawing can
//! make the window slow or stop it.

use kedge_link::extensions::parts::{self, Align, Tone};

use crate::safe;

/// Larger than any screen. It gets smaller if there's less space.
const LARGEST: f32 = 4_000.0;

/// Whatever is further away than this can't be seen anyway.
const FARTHEST: f32 = 100_000.0;

const WIDEST_STROKE: f32 = 200.0;

/// The size of a text if the author doesn't say one.
const TEXT: f32 = 12.0;
const LARGEST_TEXT: f32 = 400.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub width: f32,
    pub height: f32,
    /// For people who can't see it.
    pub label: String,
    pub shapes: Vec<Shape>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub form: Form,
    pub fill: Option<Paint>,
    /// With its width.
    pub stroke: Option<(Paint, f32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Form {
    Rectangle {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
    },
    /// Around the middle.
    Circle { x: f32, y: f32, radius: f32 },
    Line {
        points: Vec<(f32, f32)>,
        is_closed: bool,
    },
    Text {
        x: f32,
        /// The line on which the letters stand.
        y: f32,
        text: String,
        size: f32,
        align: Align,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// The theme has a colour for it.
    Tone(Tone),
    /// Red, green, blue and how much of it there is, from the highest byte to the lowest.
    Color(u32),
}

impl Drawing {
    pub fn new(width: f64, height: f64, label: &str, shapes: &[parts::Shape]) -> Self {
        Self {
            width: number(width, 1.0, LARGEST),
            height: number(height, 1.0, LARGEST),
            label: safe::line(label),
            shapes: shapes.iter().filter_map(Shape::new).collect(),
        }
    }
}

impl Shape {
    /// `None` if it's something that only a newer version of Kedge knows.
    fn new(shape: &parts::Shape) -> Option<Self> {
        let place = |place: f64| number(place, -FARTHEST, FARTHEST);
        let length = |length: f64| number(length, 0.0, FARTHEST);
        let form = match &shape.form {
            parts::Form::Rectangle {
                x,
                y,
                width,
                height,
                radius,
            } => Form::Rectangle {
                x: place(*x),
                y: place(*y),
                width: length(*width),
                height: length(*height),
                radius: length(*radius),
            },
            parts::Form::Circle { x, y, radius } => Form::Circle {
                x: place(*x),
                y: place(*y),
                radius: length(*radius),
            },
            parts::Form::Line { points, closed } => Form::Line {
                points: points.iter().map(|(x, y)| (place(*x), place(*y))).collect(),
                is_closed: *closed,
            },
            parts::Form::Text {
                x,
                y,
                text,
                size,
                align,
            } => Form::Text {
                x: place(*x),
                y: place(*y),
                text: safe::line(text),
                size: size.map_or(TEXT, |size| number(size, 1.0, LARGEST_TEXT)),
                align: *align,
            },
            parts::Form::Unknown => return None,
        };
        let paint = |name: &Option<String>| name.as_deref().map(Paint::read);
        let width = shape.stroke_width;
        let width = width.map_or(1.0, |width| number(width, 0.0, WIDEST_STROKE));
        let mut fill = paint(&shape.fill);
        let mut stroke = paint(&shape.stroke).map(|paint| (paint, width));
        // An author who forgets the colour should still see something.
        if fill.is_none() && stroke.is_none() {
            let paint = Paint::Tone(Tone::Normal);
            match &form {
                Form::Line { .. } => stroke = Some((paint, width)),
                _ => fill = Some(paint),
            }
        }
        Some(Self { form, fill, stroke })
    }
}

impl Paint {
    /// Whatever isn't a tone or a colour looks like text.
    fn read(name: &str) -> Self {
        if let Some(color) = name.strip_prefix('#').and_then(color) {
            return Self::Color(color);
        }
        let tone = serde_json::from_value(name.into());
        Self::Tone(tone.unwrap_or_default())
    }
}

/// `f80`, `ff8800` or `ff880080`.
fn color(digits: &str) -> Option<u32> {
    let is_fine = digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    let number = u32::from_str_radix(digits, 16).ok().filter(|_| is_fine)?;
    match digits.len() {
        3 => {
            let part = |shift: u32| ((number >> shift) & 0xF) * 0x11;
            Some((part(8) << 24) | (part(4) << 16) | (part(0) << 8) | 0xFF)
        }
        6 => Some((number << 8) | 0xFF),
        8 => Some(number),
        _ => None,
    }
}

/// JSON can have numbers that are too large for anything.
fn number(number: f64, least: f32, most: f32) -> f32 {
    (number as f32).clamp(least, most)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn shape(shape: Value) -> Option<Shape> {
        Shape::new(&serde_json::from_value(shape).unwrap())
    }

    #[test]
    fn colours_are_tones_or_numbers() {
        assert_eq!(Paint::read("accent"), Paint::Tone(Tone::Accent));
        assert_eq!(Paint::read("#f80"), Paint::Color(0xFF88_00FF));
        assert_eq!(Paint::read("#ff8800"), Paint::Color(0xFF88_00FF));
        assert_eq!(Paint::read("#ff880040"), Paint::Color(0xFF88_0040));
        for other in ["red", "#ff88", "#+12345", "#", ""] {
            assert_eq!(Paint::read(other), Paint::Tone(Tone::Normal), "{other}");
        }
    }

    #[test]
    fn whatever_an_author_forgets_can_still_be_seen() {
        let circle = shape(json!({ "kind": "circle", "x": 1, "y": 2, "radius": 3 })).unwrap();
        assert_eq!(circle.fill, Some(Paint::Tone(Tone::Normal)));
        let line = json!({ "kind": "line", "points": [[0, 0], [1, 1]], "strokeWidth": 3 });
        let line = shape(line).unwrap();
        assert_eq!(line.stroke, Some((Paint::Tone(Tone::Normal), 3.0)));
        assert_eq!(line.fill, None);
    }

    #[test]
    fn numbers_without_a_sense_do_no_harm() {
        let huge =
            json!({ "kind": "rectangle", "x": -1e300, "y": 5, "width": 1e300, "height": -4 });
        let Form::Rectangle {
            x, width, height, ..
        } = shape(huge).unwrap().form
        else {
            panic!()
        };
        assert_eq!((x, width, height), (-FARTHEST, FARTHEST, 0.0));
        let drawing = Drawing::new(1e300, -1.0, "a\nb", &[]);
        assert_eq!((drawing.width, drawing.height), (LARGEST, 1.0));
        assert_eq!(drawing.label, "a ⏎ b");
        assert_eq!(shape(json!({ "kind": "star" })), None);
    }
}
