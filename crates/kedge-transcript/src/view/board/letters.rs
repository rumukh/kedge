//! How large the texts of a board are, and which colour they have.

use gpui_kit::{Hsla, Rgba, black, white};

/// The distance between two lines of a text, as a multiple of its size.
pub const LINE: f32 = 1.2;

/// Smaller than this, as a multiple of the font's size, nobody can read it.
const SMALLEST: f32 = 0.72;

/// What a text consists of. All that are alike have the same size, because different ones beside
/// each other would look bad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Letters {
    /// Signs, such as the pieces of a game.
    Signs,
    /// One letter or digit.
    One,
    /// A number, or two letters.
    Few,
    Words,
}

impl Letters {
    pub fn of(lines: &[String]) -> Self {
        let [line] = lines else {
            return Self::Words;
        };
        let is_sign = |char: char| !char.is_ascii() && !char.is_alphanumeric();
        let has_letters = line.chars().any(char::is_alphabetic);
        match line.chars().count() {
            _ if line.chars().all(is_sign) => Self::Signs,
            0 | 1 => Self::One,
            2 => Self::Few,
            3..=5 if !has_letters => Self::Few,
            _ => Self::Words,
        }
    }

    fn is_like(self, other: Self) -> bool {
        let is_short = |it: Self| matches!(it, Self::One | Self::Few);
        self == other || is_short(self) && is_short(other)
    }
}

/// How much space a text needs.
#[derive(Clone, Copy, Debug)]
pub struct Needs {
    pub letters: Letters,
    pub lines: usize,
    /// Of its longest line, as a multiple of its size.
    pub width: f32,
    /// The space for it.
    pub space: (f32, f32),
}

impl Needs {
    /// The largest size with which it fits and looks good. `base` is the size of the font.
    fn most(&self, base: f32) -> f32 {
        let (width, height) = self.space;
        // In small cells, letters need all the space that there is.
        let short = (height * 0.62).max((height * 0.9).min(9.0));
        let by_height = match self.letters {
            Letters::Signs => (height * 0.8).min(base * 4.0),
            Letters::One => short.min(base * 2.2),
            Letters::Few => short.min(base * 1.45),
            Letters::Words => (height * 0.94 / (self.lines as f32 * LINE)).min(base * 1.2),
        };
        by_height.min(width * 0.88 / self.width.max(0.01))
    }
}

/// How large each text is. Words can be too long for that, and then they get more lines.
pub fn sizes(needs: &[Option<Needs>], base: f32) -> Vec<f32> {
    let size = |this: &Needs| {
        let alike = needs.iter().flatten();
        let alike = alike.filter(|it| it.letters.is_like(this.letters));
        let most = alike.map(|it| it.most(base));
        let size = most.fold(f32::INFINITY, f32::min);
        match this.letters {
            Letters::Words => {
                let one_line = this.space.1 * 0.94 / LINE;
                size.max(base * SMALLEST).min(one_line)
            }
            _ => size,
        }
    };
    let mut known: Vec<(Letters, f32, f32)> = Vec::new();
    let mut size_of = |this: &Needs| {
        // There can be thousands of them, and all that are alike get the same answer.
        let is_same = |it: &&(Letters, f32, f32)| it.0 == this.letters && it.1 == this.space.1;
        if let Some((.., size)) = known.iter().find(is_same) {
            return *size;
        }
        let size = size(this);
        known.push((this.letters, this.space.1, size));
        size
    };
    let sizes = needs
        .iter()
        .map(|needs| needs.as_ref().map_or(base, &mut size_of));
    sizes.collect()
}

/// Breaks lines between words, so that all of them fit. If there are more than `most`, the last one
/// ends with an ellipsis.
pub fn wrap(lines: &[String], most: usize, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let most = most.max(1);
    let mut wrapped: Vec<String> = Vec::new();
    for line in lines {
        if wrapped.len() > most {
            break;
        }
        let mut now = String::new();
        for word in line.split_whitespace() {
            let longer = match now.is_empty() {
                true => word.to_owned(),
                false => format!("{now} {word}"),
            };
            if fits(&longer) {
                now = longer;
                continue;
            }
            if !now.is_empty() {
                wrapped.push(std::mem::take(&mut now));
            }
            for char in word.chars() {
                now.push(char);
                if !fits(&now) && now.chars().count() > 1 {
                    now.pop();
                    wrapped.push(std::mem::replace(&mut now, char.to_string()));
                }
            }
        }
        wrapped.push(now);
    }
    if wrapped.len() > most {
        wrapped.truncate(most);
        if let Some(last) = wrapped.last_mut() {
            while !last.is_empty() && !fits(&format!("{last}…")) {
                last.pop();
            }
            last.truncate(last.trim_end().len());
            last.push('…');
        }
    }
    wrapped
}

/// How bright a colour is for the eye, from 0 to 1.
fn brightness(color: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = color.into();
    let part = |part: f32| match part <= 0.040_45 {
        true => part / 12.92,
        false => ((part + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
}

/// How well two colours can be told apart, from 1 to 21.
fn contrast(one: Hsla, other: Hsla) -> f32 {
    let (one, other) = (brightness(one), brightness(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// The colour of a text, or black or white if that's easier to read. On a strong colour, white is,
/// although the numbers say something else.
pub fn readable(color: Hsla, below: Hsla, enough: f32) -> Hsla {
    let own = contrast(color, below);
    if own >= enough {
        return color;
    }
    match (contrast(white(), below), contrast(black(), below)) {
        (white_is, _) if white_is >= 3.2 && white_is > own * 0.5 => white(),
        (_, black_is) if black_is > own => black(),
        _ => color,
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::rgb;

    use super::*;

    fn needs(text: &str, width: f32, space: (f32, f32)) -> Option<Needs> {
        Some(Needs {
            letters: Letters::of(&[text.into()]),
            lines: 1,
            width,
            space,
        })
    }

    #[test]
    fn texts_that_are_alike_have_the_same_size() {
        // The numbers of a calendar.
        let cell = (46.0, 41.0);
        let days = sizes(&[needs("1", 0.6, cell), None, needs("31", 1.2, cell)], 14.0);
        assert_eq!(days[0], days[2]);
        assert!((days[0] - 20.3).abs() < 0.01, "{days:?}");
        // A long text doesn't make the numbers small, and no short word is larger than it.
        let long = needs("Team lunch", 5.0, cell);
        let mixed = sizes(
            &[needs("1", 0.6, cell), long, needs("Tax", 1.7, cell)],
            14.0,
        );
        assert!(mixed[0] > 20.0);
        assert_eq!(mixed[1], mixed[2]);
        assert!((mixed[1] - 14.0 * SMALLEST).abs() < 0.01);
        // In the smallest cells, digits are as large as they can be.
        let tiny = sizes(&[needs("8", 0.6, (10.0, 10.0))], 14.0);
        assert_eq!(tiny, [9.0]);
    }

    #[test]
    fn letters_and_signs_can_be_told_apart() {
        for (text, letters) in [
            ("7", Letters::One),
            ("é", Letters::One),
            ("+", Letters::One),
            ("♜", Letters::Signs),
            ("🚩", Letters::Signs),
            ("♟\u{fe0e}", Letters::Signs),
            ("31", Letters::Few),
            ("2048", Letters::Few),
            ("He", Letters::Few),
            ("Tax", Letters::Words),
            ("1234567", Letters::Words),
        ] {
            assert_eq!(Letters::of(&[text.into()]), letters, "{text}");
        }
    }

    #[test]
    fn long_texts_get_more_lines() {
        let wrap = |text: &str, most: usize| {
            let lines: Vec<String> = text.lines().map(Into::into).collect();
            super::wrap(&lines, most, |line| line.chars().count() <= 6)
        };
        assert_eq!(wrap("Team lunch", 3), ["Team", "lunch"]);
        assert_eq!(wrap("a b c d e", 3), ["a b c", "d e"]);
        assert_eq!(wrap("Donaudampfschiff", 3), ["Donaud", "ampfsc", "hiff"]);
        assert_eq!(wrap("one two three four", 2), ["one", "two…"]);
        assert_eq!(wrap("12\nLunch with", 3), ["12", "Lunch", "with"]);
    }

    #[test]
    fn everybody_can_read_a_text_on_its_colour() {
        let (dark, light): (Hsla, Hsla) = (rgb(0x1f_23_28).into(), rgb(0xe6_ed_f3).into());
        let blue: Hsla = rgb(0x4a_86_a0).into();
        assert_eq!(readable(dark, blue, 7.0), white());
        assert_eq!(readable(light, blue, 7.0), white());
        let wood: Hsla = rgb(0xd9_b9_8f).into();
        assert_eq!(readable(light, wood, 7.0), black());
        assert_eq!(readable(dark, wood, 7.0), dark);
        assert_eq!(readable(dark, white(), 7.0), dark);
    }
}
