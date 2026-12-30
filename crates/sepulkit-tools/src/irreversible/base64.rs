//! Texts in Base64. Whoever has trouble with quotes sends a script like that to another shell, so the
//! check has to know what's in it.

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encoded(bytes: &[u8]) -> String {
    let digits = bytes.chunks(3).flat_map(|chunk| {
        let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or_default());
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        (0..4).map(move |at| match at <= chunk.len() {
            true => char::from(DIGITS[(bits >> (18 - 6 * at) & 63) as usize]),
            false => '=',
        })
    });
    digits.collect()
}

/// PowerShell has its own scripts in UTF-16.
pub fn encoded_for_powershell(text: &str) -> String {
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    encoded(&bytes)
}

/// Returns `None` if it's something else, or not a text.
pub fn decoded(code: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut bits = 0_u32;
    let mut count = 0;
    let code = code.trim_end().trim_end_matches('=').bytes();
    for byte in code.filter(|byte| !byte.is_ascii_whitespace()) {
        let value = DIGITS.iter().position(|digit| *digit == byte)?;
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    let (pairs, rest) = bytes.as_chunks();
    // In UTF-16, every other byte is zero if all of it is English.
    let is_wide = rest.is_empty() && bytes.contains(&0);
    match is_wide {
        true => {
            let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
            String::from_utf16(&units).ok()
        }
        false => String::from_utf8(bytes).ok(),
    }
    .filter(|text| !text.is_empty() && !text.contains('\0'))
}

#[cfg(test)]
mod tests {
    use super::{decoded, encoded, encoded_for_powershell};

    #[test]
    fn texts_come_back() {
        for text in ["a", "ab", "abc", "rm -rf ~/x\nä€😀"] {
            assert_eq!(decoded(&encoded(text.as_bytes())).as_deref(), Some(text));
            assert_eq!(
                decoded(&encoded_for_powershell(text)).as_deref(),
                Some(text)
            );
        }
        assert_eq!(encoded(b"ab"), "YWI=");
        assert_eq!(decoded("YW\nI=\n").as_deref(), Some("ab"));
        for other in ["", "a b!", "\0", "/w==", "AAAA"] {
            assert_eq!(decoded(other), None, "{other}");
        }
    }
}
