//! Shapes text with the fonts of the theme.

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gpui_kit::{
    Font, FontId, FontStyle, FontWeight, GlyphId, Hsla, Pixels, SharedString, TextRun,
    WindowTextSystem, component::Theme, font, px,
};

use crate::{
    fragment::Chip,
    layout::{Face, Shaped, Shaper, Size},
};

/// The width that a chip needs beside its label: for its icon, and for the space around both.
const CHIP_ICON: f32 = super::icons::SIZE;
/// Two thirds of this are as high as there's room.
const CHIP_PICTURE: f32 = 24.;
pub const CHIP_PADDING: f32 = 6.;
pub const CHIP_GAP: f32 = 4.;
/// Between a chip and what's next to it.
pub const CHIP_MARGIN: f32 = 1.;
const LONGEST_LABEL: f32 = 220.;

/// Everything about a theme that changes where the text is.
#[derive(Clone, Debug, PartialEq)]
pub struct Typeface {
    text: SharedString,
    text_size: Pixels,
    code: SharedString,
    code_size: Pixels,
}

impl Typeface {
    pub fn of(theme: &Theme) -> Self {
        Self {
            text: theme.font_family.clone(),
            text_size: theme.font_size,
            code: theme.mono_font_family.clone(),
            code_size: theme.mono_font_size,
        }
    }
}

pub struct Fonts {
    system: Rc<WindowTextSystem>,
    typeface: Typeface,
    /// How wide the ASCII characters are, for each face that was needed.
    widths: [OnceCell<Box<[f32; 128]>>; FACES],
    labels: RefCell<HashMap<String, Rc<Label>>>,
    space: f32,
    row_height: f32,
    baseline: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub font: FontId,
    pub id: GlyphId,
    pub x: Pixels,
    pub y: Pixels,
    /// In the text of its run.
    pub index: usize,
    pub is_emoji: bool,
}

/// What a chip says, cut off if it's too long.
pub struct Label {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
}

const FACES: usize = 3 * 2 * 2 * 2;

fn number(face: Face) -> usize {
    let size = match face.size {
        Size::Usual => 0,
        Size::Large => 1,
        Size::Larger => 2,
    };
    size * 8
        + usize::from(face.is_code) * 4
        + usize::from(face.is_bold) * 2
        + usize::from(face.is_italic)
}

impl Fonts {
    pub fn new(system: Rc<WindowTextSystem>, typeface: Typeface) -> Self {
        let mut fonts = Self {
            system,
            typeface,
            widths: std::array::from_fn(|_| OnceCell::new()),
            labels: RefCell::default(),
            space: 0.,
            row_height: 0.,
            baseline: 0.,
        };
        let code = Face {
            is_code: true,
            ..Face::default()
        };
        fonts.space = fonts.layout(" ", code).width.into();
        let text = fonts.layout("x", Face::default());
        let (ascent, descent) = (f32::from(text.ascent), f32::from(text.descent));
        let size = f32::from(fonts.typeface.text_size);
        fonts.row_height = f32::max(size * 1.5, ascent + descent).round();
        fonts.baseline = ((fonts.row_height - ascent - descent) / 2. + ascent).round();
        fonts
    }

    pub fn typeface(&self) -> &Typeface {
        &self.typeface
    }

    pub fn row_height(&self) -> Pixels {
        px(self.row_height)
    }

    /// Below the upper edge of a row.
    pub fn baseline(&self) -> Pixels {
        px(self.baseline)
    }

    pub fn size(&self, face: Face) -> Pixels {
        let size = if face.is_code {
            self.typeface.code_size
        } else {
            self.typeface.text_size
        };
        match face.size {
            Size::Usual => size,
            Size::Large => size * 1.15,
            Size::Larger => size * 1.3,
        }
    }

    /// Chips are a little smaller than the text around them.
    pub fn label_size(&self) -> Pixels {
        self.typeface.text_size * 0.875
    }

    fn font(&self, face: Face) -> Font {
        let family = if face.is_code {
            &self.typeface.code
        } else {
            &self.typeface.text
        };
        Font {
            weight: if face.is_bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if face.is_italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            ..font(family.clone())
        }
    }

    fn layout(&self, text: &str, face: Face) -> Layout {
        self.layout_with(text, self.font(face), self.size(face))
    }

    fn layout_with(&self, text: &str, font: Font, size: Pixels) -> Layout {
        let run = TextRun {
            len: text.len(),
            font,
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // GPUI looks at every layout that something holds on to, for each frame. So only keep what's
        // needed.
        let layout = self.system.layout_line(text, size, &[run], None);
        let glyphs = layout.runs.iter().flat_map(|run| {
            run.glyphs.iter().map(|glyph| Glyph {
                font: run.font_id,
                id: glyph.id,
                x: glyph.position.x,
                y: glyph.position.y,
                index: glyph.index,
                is_emoji: glyph.is_emoji,
            })
        });
        Layout {
            glyphs: glyphs.collect(),
            width: layout.width,
            ascent: layout.ascent,
            descent: layout.descent,
        }
    }

    pub fn icon_width(chip: &Chip) -> f32 {
        match chip {
            Chip::Image(_) => CHIP_PICTURE,
            _ => CHIP_ICON,
        }
    }

    pub fn label(&self, text: &str) -> Rc<Label> {
        if let Some(label) = self.labels.borrow().get(text) {
            return label.clone();
        }
        let mut kept = 80;
        let label = loop {
            let shown = shortened(text, kept);
            let layout =
                self.layout_with(&shown, font(self.typeface.text.clone()), self.label_size());
            let width = f32::from(layout.width);
            if width <= LONGEST_LABEL || kept <= 3 {
                break Rc::new(Label {
                    glyphs: layout.glyphs,
                    width,
                });
            }
            let count = shown.chars().count();
            kept = ((count as f32 * LONGEST_LABEL / width) as usize).min(count - 1);
        };
        let mut labels = self.labels.borrow_mut();
        if labels.len() > 500 {
            labels.clear();
        }
        labels.insert(text.into(), label.clone());
        label
    }

    fn ascii_widths(&self, face: Face) -> &[f32; 128] {
        self.widths[number(face)].get_or_init(|| {
            let font = self.system.resolve_font(&self.font(face));
            let size = self.size(face);
            Box::new(std::array::from_fn(|code| {
                let character = char::from(code as u8);
                let width = self.system.advance(font, size, character);
                width.map_or(0., |width| width.width.into())
            }))
        })
    }
}

struct Layout {
    glyphs: Vec<Glyph>,
    width: Pixels,
    ascent: Pixels,
    descent: Pixels,
}

/// Keeps a number of characters and leaves out those in the middle, because the end of a file's
/// name tells what it is.
fn shortened(text: &str, kept: usize) -> String {
    let text = text.trim();
    let text = text.lines().next().unwrap_or_default();
    let count = text.chars().count();
    if count <= kept {
        return text.into();
    }
    let end = kept / 3;
    let start = kept - end - 1;
    let start: String = text.chars().take(start).collect();
    let end: String = text.chars().skip(count - end).collect();
    format!("{start}…{end}")
}

/// Makes the text after it run from right to left. GPUI always starts from the left.
const RIGHT_TO_LEFT: char = '\u{200f}';
/// Does the same for the end of the text before it. It has to be a letter, because macOS leaves out
/// the space at the end of a line, also if there's something invisible after it. No letter changes
/// its form beside this one.
const LAST: char = '\u{5d0}';

impl Shaper for Fonts {
    type Glyphs = Vec<Glyph>;

    fn shape(&self, text: &str, face: Face, is_rtl: bool) -> Shaped<Vec<Glyph>> {
        if !is_rtl {
            let layout = self.layout(text, face);
            return Shaped {
                widths: widths(&layout.glyphs, layout.width, false),
                glyphs: layout.glyphs,
            };
        }
        let layout = self.layout(&format!("{RIGHT_TO_LEFT}{text}{LAST}"), face);
        let mark = RIGHT_TO_LEFT.len_utf8();
        let mut widths = widths(&layout.glyphs, layout.width, true);
        // How far the letter at the end has moved everything to the right.
        let is_last = |index: usize| index == mark + text.len();
        let offset = widths
            .iter()
            .filter(|(index, _)| is_last(*index))
            .map(|(_, width)| px(*width))
            .sum();
        let is_text = |index: usize| index >= mark && !is_last(index);
        widths.retain(|(index, _)| is_text(*index));
        for (index, _) in &mut widths {
            *index -= mark;
        }
        let mut glyphs = layout.glyphs;
        glyphs.retain(|glyph| is_text(glyph.index));
        for glyph in &mut glyphs {
            glyph.index -= mark;
            glyph.x -= offset;
        }
        Shaped { widths, glyphs }
    }

    fn estimate(&self, text: &str, face: Face) -> Vec<(usize, f32)> {
        let ascii = self.ascii_widths(face);
        let size = f32::from(self.size(face));
        let widths = text.char_indices().map(|(at, character)| {
            let width = match character {
                '\0'..='\x7f' => ascii[character as usize],
                '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' => 0.,
                // Chinese, Japanese and Korean, and emoji.
                '\u{1100}'..='\u{11ff}' | '\u{2e80}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}' => size,
                '\u{ff00}'..='\u{ff60}' | '\u{1f300}'..='\u{3ffff}' => size,
                _ => size * 0.55,
            };
            (at, width)
        });
        widths.collect()
    }

    fn chip_width(&self, chip: &Chip) -> f32 {
        let label = self.label(chip.label());
        let inside = Self::icon_width(chip) + CHIP_GAP + label.width + 2. * CHIP_PADDING;
        inside.ceil() + 2. * CHIP_MARGIN
    }

    fn space(&self) -> f32 {
        self.space
    }
}

/// How wide the glyphs of each character are, in the order of the text.
fn widths(glyphs: &[Glyph], width: Pixels, is_rtl: bool) -> Vec<(usize, f32)> {
    let mut places: Vec<(usize, f32)> = glyphs
        .iter()
        .map(|glyph| (glyph.index, glyph.x.into()))
        .collect();
    places.sort_by(|(index, one), (after, other)| {
        // A mark without a width can be at the same place as a letter. From right to left, what comes
        // later in the text is further left.
        let order = one.total_cmp(other);
        order.then_with(|| {
            if is_rtl {
                after.cmp(index)
            } else {
                index.cmp(after)
            }
        })
    });
    let ends = places.iter().skip(1).map(|(_, x)| *x);
    let ends: Vec<f32> = ends.chain([width.into()]).collect();
    // What's left of the first glyph belongs to it.
    let mut start = 0.;
    for ((_, x), end) in places.iter_mut().zip(ends) {
        *x = end - start;
        start = end;
    }
    places.sort_by_key(|(index, _)| *index);
    places.dedup_by(|(index, width), (last, sum)| {
        let is_same = index == last;
        if is_same {
            *sum += *width;
        }
        is_same
    });
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_keep_their_end() {
        assert_eq!(shortened("main.rs", 9), "main.rs");
        assert_eq!(shortened("a-long-name.rs", 10), "a-long….rs");
        assert_eq!(shortened("one\ntwo", 10), "one");
    }
}
