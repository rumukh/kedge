//! Where something in the JavaScript of an extension is in its TypeScript.

use serde::Deserialize;

/// What the builder has written down about each piece of the JavaScript.
#[derive(Clone, Debug, Default)]
pub struct Positions {
    /// For each line of the JavaScript: the start of a piece, and the line and column that it comes
    /// from. All from 0.
    lines: Vec<Vec<[usize; 3]>>,
}

impl Positions {
    /// Reads a source map. Without a valid one, positions stay as they are.
    pub fn read(map: &str) -> Self {
        #[derive(Deserialize)]
        struct Map {
            mappings: String,
        }
        let map: Option<Map> = serde_json::from_str(map).ok();
        Self {
            lines: map.map_or_else(Vec::new, |map| read_mappings(&map.mappings)),
        }
    }

    /// Both positions start at 1.
    pub fn find(&self, line: usize, column: usize) -> Option<(usize, usize)> {
        let pieces = self.lines.get(line.checked_sub(1)?)?;
        let column = column.saturating_sub(1);
        let piece = pieces.iter().rev().find(|[start, ..]| *start <= column);
        let [_, line, column] = piece.or(pieces.first())?;
        Some((line + 1, column + 1))
    }

    /// Replaces the positions in the lines of a stack, which look like `at run (extension:6:20)`.
    pub fn translate(&self, stack: &str, file: &str) -> String {
        const START: &str = "extension:";
        let translate = |line: &str| {
            let (before, rest) = line.split_once(START)?;
            let end = rest.find(|char: char| !char.is_ascii_digit() && char != ':');
            let (position, after) = rest.split_at(end.unwrap_or(rest.len()));
            let (line, column) = position.split_once(':').unwrap_or((position, "1"));
            let (line, column) = self.find(line.parse().ok()?, column.parse().ok()?)?;
            Some(format!("{before}{file}:{line}:{column}{after}"))
        };
        let lines = stack
            .lines()
            .map(|line| translate(line).unwrap_or_else(|| line.replace("extension:", file)));
        lines.collect::<Vec<_>>().join("\n")
    }
}

/// Each line ends in `;` and each piece in `,`. A piece has numbers that say how much further it's
/// than the last one: its column, the file, the line and the column that it comes from.
fn read_mappings(mappings: &str) -> Vec<Vec<[usize; 3]>> {
    let (mut line_from, mut column_from) = (0_i64, 0_i64);
    let mut lines = Vec::new();
    for line in mappings.split(';') {
        let mut column = 0_i64;
        let mut pieces = Vec::new();
        for piece in line.split(',') {
            let numbers = read_numbers(piece);
            let [ahead, _, line, from, ..] = numbers[..] else {
                column += numbers.first().unwrap_or(&0);
                continue;
            };
            column += ahead;
            line_from += line;
            column_from += from;
            let position = [column, line_from, column_from];
            pieces.push(position.map(|number| usize::try_from(number).unwrap_or(0)));
        }
        lines.push(pieces);
    }
    lines
}

/// Numbers in Base64, five bits per character. The sixth says that there's more, and the first bit
/// of a number is its sign.
fn read_numbers(text: &str) -> Vec<i64> {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut numbers = Vec::new();
    let (mut number, mut shift) = (0_i64, 0);
    for byte in text.bytes() {
        let Some(digit) = DIGITS.iter().position(|digit| *digit == byte) else {
            return numbers;
        };
        number |= ((digit & 31) as i64) << shift;
        if digit & 32 != 0 && shift < 50 {
            shift += 5;
            continue;
        }
        numbers.push(if number & 1 == 1 {
            -(number >> 1)
        } else {
            number >> 1
        });
        (number, shift) = (0, 0);
    }
    numbers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_lead_back_to_the_source() {
        // From `let a: number = 1;\nthrow a;`, with the types left out.
        let map =
            r#"{"version":3,"mappings":"AAAA,IAAI,CAAC,GAAW,CAAC,CAAC;AAClB,MAAM,CAAC,CAAC"}"#;
        let positions = Positions::read(map);
        assert_eq!(positions.find(1, 1), Some((1, 1)));
        assert_eq!(positions.find(1, 5), Some((1, 5)));
        // Behind the type.
        assert_eq!(positions.find(1, 9), Some((1, 17)));
        assert_eq!(positions.find(2, 7), Some((2, 7)));
        assert_eq!(positions.find(9, 1), None);

        let stack = "at run (extension:1:9)\nat <anonymous> (extension:2:7)\nat other";
        let expected = "at run (todo.ts:1:17)\nat <anonymous> (todo.ts:2:7)\nat other";
        assert_eq!(positions.translate(stack, "todo.ts"), expected);
    }
}
