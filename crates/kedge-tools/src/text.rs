//! What there is to know about a text file apart from its text: the encoding, the byte order mark
//! and the line ends.

use memchr::memchr_iter;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf8WithMark,
    /// Always with a mark. Windows PowerShell writes files like this.
    Utf16Little,
    Utf16Big,
}

const UTF8_MARK: &[u8] = b"\xef\xbb\xbf";
const LITTLE_MARK: &[u8] = b"\xff\xfe";
const BIG_MARK: &[u8] = b"\xfe\xff";

impl Encoding {
    /// Looks at the beginning of a file. Without a mark, it's taken for UTF-8.
    pub fn of(start: &[u8]) -> Self {
        if start.starts_with(UTF8_MARK) {
            Self::Utf8WithMark
        } else if start.starts_with(LITTLE_MARK) {
            Self::Utf16Little
        } else if start.starts_with(BIG_MARK) {
            Self::Utf16Big
        } else {
            Self::Utf8
        }
    }

    pub fn mark(self) -> &'static [u8] {
        match self {
            Self::Utf8 => b"",
            Self::Utf8WithMark => UTF8_MARK,
            Self::Utf16Little => LITTLE_MARK,
            Self::Utf16Big => BIG_MARK,
        }
    }

    /// Returns UTF-8 without a mark, or `None` if the file isn't text.
    ///
    /// Bytes that don't belong in UTF-8, such as those of an older encoding, stay as they are.
    pub fn decode(self, mut file: Vec<u8>) -> Option<Vec<u8>> {
        file.drain(..self.mark().len());
        let from_bytes = match self {
            Self::Utf8 | Self::Utf8WithMark => return (!is_binary(&file)).then_some(file),
            Self::Utf16Little => u16::from_le_bytes,
            Self::Utf16Big => u16::from_be_bytes,
        };
        let (units, rest) = file.as_chunks::<2>();
        let units: Vec<u16> = units.iter().copied().map(from_bytes).collect();
        let text = String::from_utf16(&units).ok()?;
        (rest.is_empty() && !text.contains('\0')).then(|| text.into_bytes())
    }

    /// The opposite of [`decode`](Self::decode).
    pub fn encode(self, text: Vec<u8>) -> Vec<u8> {
        let to_bytes = match self {
            Self::Utf8 => return text,
            Self::Utf8WithMark => return [UTF8_MARK, &text].concat(),
            Self::Utf16Little => u16::to_le_bytes,
            Self::Utf16Big => u16::to_be_bytes,
        };
        let text = String::from_utf8_lossy(&text);
        let mut file = self.mark().to_vec();
        file.extend(text.encode_utf16().flat_map(to_bytes));
        file
    }
}

/// Git decides it the same way.
pub fn is_binary(start: &[u8]) -> bool {
    start.iter().take(8000).any(|byte| *byte == 0)
}

/// The line end that a text mostly uses. Windows and everyone else disagree about it.
pub fn line_end(text: &[u8]) -> &'static str {
    let mut all = 0;
    let mut windows = 0;
    for at in memchr_iter(b'\n', text) {
        all += 1;
        windows += usize::from(at > 0 && text[at - 1] == b'\r');
    }
    if windows * 2 > all { "\r\n" } else { "\n" }
}

/// Gives every line the same end.
pub fn with_line_end(text: &str, line_end: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', line_end)
}

pub fn count_lines(text: &[u8]) -> usize {
    let ends = memchr_iter(b'\n', text).count();
    ends + usize::from(!text.is_empty() && !text.ends_with(b"\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_encoding_survives_the_round_trip() {
        let text = "ä\r\n日本 😀\n";
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8WithMark,
            Encoding::Utf16Little,
            Encoding::Utf16Big,
        ] {
            let file = encoding.encode(text.into());
            assert_eq!(Encoding::of(&file), encoding);
            assert_eq!(encoding.decode(file).unwrap(), text.as_bytes());
        }
        // An old encoding is neither UTF-8 nor binary.
        let old = b"gr\xfc\xdfe".to_vec();
        assert_eq!(Encoding::Utf8.decode(old.clone()).unwrap(), old);
        for binary in [
            &b"\x7fELF\0"[..],
            b"\xff\xfea",
            b"\xff\xfe\0\xd8",
            b"\xff\xfe\0\0",
        ] {
            assert_eq!(
                Encoding::of(binary).decode(binary.to_vec()),
                None,
                "{binary:?}"
            );
        }
    }

    #[test]
    fn the_majority_decides_about_line_ends() {
        assert_eq!(line_end(b""), "\n");
        assert_eq!(line_end(b"a\r\nb\r\nc\n"), "\r\n");
        assert_eq!(line_end(b"a\r\nb\nc\n"), "\n");
        assert_eq!(with_line_end("a\nb\r\n", "\r\n"), "a\r\nb\r\n");
    }
}
