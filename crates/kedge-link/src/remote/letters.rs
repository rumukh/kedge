//! Bytes as text that people can read out and type.
//!
//! This is Crockford's Base32. It has no I, L, O and U, so nobody takes a letter for a number.

const LETTERS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// `number` has to be below 32.
pub fn letter(number: u8) -> char {
    char::from(LETTERS[usize::from(number)])
}

/// Reads a letter or a digit the way that people write it.
pub fn number(letter: char) -> Option<u8> {
    let letter = match letter.to_ascii_lowercase() {
        'o' => '0',
        'i' | 'l' => '1',
        letter => letter,
    };
    let mut letters = LETTERS.iter();
    let number = letters.position(|it| char::from(*it) == letter)?;
    u8::try_from(number).ok()
}

pub fn write(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut rest, mut count) = (0_u16, 0);
    for byte in bytes {
        rest = rest << 8 | u16::from(*byte);
        count += 8;
        while count >= 5 {
            count -= 5;
            text.push(letter((rest >> count) as u8 & 31));
        }
    }
    if count > 0 {
        text.push(letter((rest << (5 - count)) as u8 & 31));
    }
    text
}

/// `None` unless [`write`] has written exactly this.
pub fn read(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 5 / 8);
    let (mut rest, mut count) = (0_u16, 0);
    for letter in text.chars() {
        rest = rest << 5 | u16::from(number(letter)?);
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((rest >> count) as u8);
        }
    }
    (write(&bytes) == text).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_survive_as_letters() {
        assert_eq!(write(b"\xff\x00\x01"), "zw002");
        for length in 0..40_u8 {
            let bytes: Vec<u8> = (0..length).map(|it| it.wrapping_mul(167)).collect();
            assert_eq!(read(&write(&bytes)), Some(bytes));
        }
        // Each content has one spelling only.
        for odd in ["ZW002", "zw003", "zx", "z-w002", "zwoo2", "zw002u"] {
            assert_eq!(read(odd), None, "{odd}");
        }
    }
}
