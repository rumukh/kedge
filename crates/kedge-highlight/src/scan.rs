//! Walks through a line.

/// `at` is always between two characters. All steps are over whole characters, or over bytes that
/// can't be in the middle of one.
pub(crate) struct Scan<'a> {
    pub text: &'a str,
    pub at: usize,
}

impl<'a> Scan<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    pub fn byte(&self) -> Option<u8> {
        self.peek(0)
    }

    pub fn peek(&self, ahead: usize) -> Option<u8> {
        self.text.as_bytes().get(self.at + ahead).copied()
    }

    pub fn is_done(&self) -> bool {
        self.at >= self.text.len()
    }

    pub fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    pub fn starts_with(&self, what: &str) -> bool {
        self.text.as_bytes()[self.at..].starts_with(what.as_bytes())
    }

    /// Goes behind this if it's here.
    pub fn take(&mut self, what: &str) -> bool {
        let is_here = !what.is_empty() && self.starts_with(what);
        if is_here {
            self.at += what.len();
        }
        is_here
    }

    pub fn skip_char(&mut self) {
        self.at += self.rest().chars().next().map_or(0, char::len_utf8);
    }

    pub fn skip_while(&mut self, is_part: impl Fn(u8) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.bytes().position(|byte| !is_part(byte));
        let part = &rest[..end.unwrap_or(rest.len())];
        self.at += part.len();
        part
    }

    pub fn skip_spaces(&mut self) {
        self.skip_while(is_space);
    }

    pub fn word(&mut self) -> &'a str {
        self.skip_while(is_word)
    }

    pub fn skip_rest(&mut self) {
        self.at = self.text.len();
    }

    /// The next byte that isn't a space.
    pub fn next_visible(&self) -> Option<u8> {
        self.rest().bytes().find(|byte| !is_space(*byte))
    }

    /// Whether nothing but spaces was before.
    pub fn is_first(&self) -> bool {
        self.text[..self.at].bytes().all(is_space)
    }

    /// Goes behind a number, such as `1_000`, `0xff`, `1.5e-3` or `10ms`.
    pub fn number(&mut self) {
        let is_hex = self.starts_with("0x") || self.starts_with("0X");
        let mut last = b'0';
        while let Some(byte) = self.byte() {
            let is_part = match byte {
                // C++ writes `1'000`.
                b'.' | b'\'' => self.peek(1).is_some_and(|next| next.is_ascii_digit()),
                b'+' | b'-' => {
                    let is_exponent = matches!(last, b'e' | b'E') && !is_hex;
                    is_exponent && self.peek(1).is_some_and(|next| next.is_ascii_digit())
                }
                _ => byte.is_ascii_alphanumeric() || byte == b'_',
            };
            if !is_part {
                break;
            }
            last = byte;
            self.at += 1;
        }
    }

    /// Goes behind a `\n`, `\x1b`, `\u{1F600}` and the like. The backslash is here.
    pub fn escape(&mut self) {
        self.at += 1;
        let digits = match self.byte() {
            Some(b'x') => 2,
            Some(b'u') => 4,
            Some(b'U') => 8,
            _ => return self.skip_char(),
        };
        self.at += 1;
        if self.byte() == Some(b'{') {
            let end = self.rest().bytes().take(12).position(|byte| byte == b'}');
            self.at += end.map_or(0, |end| end + 1);
            return;
        }
        for _ in 0..digits {
            if self.byte().is_some_and(|byte| byte.is_ascii_hexdigit()) {
                self.at += 1;
            }
        }
    }
}

pub(crate) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Everything that isn't ASCII counts as a part of a word, so a word never ends in the middle of
/// a character.
pub(crate) fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// A number for a word, to recognize it later.
pub(crate) fn hash(word: &str) -> u32 {
    word.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}
