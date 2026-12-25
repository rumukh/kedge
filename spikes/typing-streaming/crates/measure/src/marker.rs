//! The strip of black and white cells that connects a window to its measurement.
//!
//! The window paints it with every frame. Whoever reads the screen can then tell which frame is
//! showing, how many key presses that frame contains and how much of the stream it contains.

/// Edge length of one cell in physical pixels. Large enough to survive colour conversion.
pub const CELL: u32 = 6;
pub const CELLS: usize = SYNC_BITS + FRAME_BITS + KEY_BITS + TOKEN_BITS + CHECK_BITS;
/// Size of the strip in physical pixels.
pub const WIDTH: u32 = CELL * CELLS as u32;
pub const HEIGHT: u32 = CELL;

const SYNC: u64 = 0b1011_0010;
const SYNC_BITS: usize = 8;
const FRAME_BITS: usize = 20;
const KEY_BITS: usize = 20;
const TOKEN_BITS: usize = 24;
const CHECK_BITS: usize = 8;

/// What one painted frame contains. Each counter wraps, see [`unwrap_counter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marker {
    /// Frames painted so far.
    pub frame: u32,
    /// Typed characters the prompt editor shows in this frame.
    pub keys: u32,
    /// Streamed tokens handed to the transcript so far.
    pub tokens: u32,
}

impl Marker {
    pub const FRAME_RANGE: u64 = 1 << FRAME_BITS;
    pub const KEY_RANGE: u64 = 1 << KEY_BITS;

    /// The cells from left to right. `true` is white.
    pub fn cells(self) -> [bool; CELLS] {
        let mut cells = [false; CELLS];
        let mut at = 0;
        let mut put = |value: u64, bits: usize| {
            for bit in (0..bits).rev() {
                cells[at] = value >> bit & 1 == 1;
                at += 1;
            }
        };
        put(SYNC, SYNC_BITS);
        put(self.frame.into(), FRAME_BITS);
        put(self.keys.into(), KEY_BITS);
        put(self.tokens.into(), TOKEN_BITS);
        put(self.check().into(), CHECK_BITS);
        cells
    }

    /// `None` unless every cell is intact, so a covered strip never yields a wrong number.
    pub fn from_cells(cells: &[bool; CELLS]) -> Option<Self> {
        let mut at = 0;
        let mut take = |bits: usize| {
            let value = cells[at..at + bits]
                .iter()
                .fold(0u64, |value, &cell| value << 1 | u64::from(cell));
            at += bits;
            value
        };
        let sync = take(SYNC_BITS);
        let marker = Self {
            frame: take(FRAME_BITS) as u32,
            keys: take(KEY_BITS) as u32,
            tokens: take(TOKEN_BITS) as u32,
        };
        let check = take(CHECK_BITS);
        (sync == SYNC && check == u64::from(marker.check())).then_some(marker)
    }

    /// Reads one row of BGRA pixels that starts at the strip's left edge.
    pub fn from_bgra(row: &[u8]) -> Option<Self> {
        let mut cells = [false; CELLS];
        for (ix, cell) in cells.iter_mut().enumerate() {
            let pixel = (ix * CELL as usize + CELL as usize / 2) * 4;
            let bgr = row.get(pixel..pixel + 3)?;
            *cell = bgr.iter().map(|&channel| u32::from(channel)).sum::<u32>() > 3 * 127;
        }
        Self::from_cells(&cells)
    }

    /// CRC-8 (polynomial 0x07) of the counters as they are transmitted.
    fn check(self) -> u8 {
        let frame = u64::from(self.frame) % (1 << FRAME_BITS);
        let keys = u64::from(self.keys) % (1 << KEY_BITS);
        let tokens = u64::from(self.tokens) % (1 << TOKEN_BITS);
        let bits = frame << (KEY_BITS + TOKEN_BITS) | keys << TOKEN_BITS | tokens;
        bits.to_be_bytes().iter().fold(0xff, |crc, byte| {
            (0..8).fold(crc ^ byte, |crc, _| {
                if crc & 0x80 != 0 {
                    crc << 1 ^ 0x07
                } else {
                    crc << 1
                }
            })
        })
    }
}

/// Continues `previous` with a counter that wraps at `range`.
pub fn unwrap_counter(previous: u64, raw: u32, range: u64) -> u64 {
    let step = (u64::from(raw) + range - previous % range) % range;
    // A step back shows up as almost a whole turn. Treat it as no progress.
    if step > range / 2 {
        previous
    } else {
        previous + step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(marker: Marker, white: u8, black: u8) -> Vec<u8> {
        marker
            .cells()
            .iter()
            .flat_map(|&cell| [if cell { white } else { black }; CELL as usize * 4])
            .collect()
    }

    #[test]
    fn survives_a_round_trip_through_dimmed_pixels() {
        let marker = Marker {
            frame: 0xf_1234,
            keys: 18_000,
            tokens: 1_234_567,
        };
        assert_eq!(Marker::from_bgra(&pixels(marker, 210, 40)), Some(marker));
    }

    #[test]
    fn a_partly_covered_strip_is_rejected() {
        let intact = pixels(
            Marker {
                frame: 77,
                keys: 5,
                tokens: 900,
            },
            255,
            0,
        );
        for start in (0..CELLS - 4).map(|cell| cell * CELL as usize * 4) {
            for cover in [0, 255] {
                let mut covered = intact.clone();
                covered[start..start + 4 * CELL as usize * 4].fill(cover);
                if covered != intact {
                    assert_eq!(
                        Marker::from_bgra(&covered),
                        None,
                        "cover {cover} at {start}"
                    );
                }
            }
        }
        assert_eq!(Marker::from_bgra(&intact[..intact.len() / 2]), None);
    }

    #[test]
    fn counters_continue_past_their_range_and_never_go_back() {
        let range = Marker::KEY_RANGE;
        assert_eq!(unwrap_counter(range - 2, 3, range), range + 3);
        assert_eq!(unwrap_counter(range + 3, 3, range), range + 3);
        assert_eq!(unwrap_counter(range + 3, 1, range), range + 3);
    }
}
