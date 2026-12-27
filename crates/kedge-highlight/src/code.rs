//! Languages that consist of words, strings and comments, which is most of them.

use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

use crate::{
    Inside, Kind, Marked, Place, Spans, Until, add,
    markup::{self, Tags},
    scan::{Scan, hash, is_space, is_word},
};

/// What's special about a language.
pub(crate) struct Syntax {
    pub words: Lists,
    pub ignores_case: bool,
    pub line_comments: &'static [&'static str],
    pub comment: Option<(&'static str, &'static str)>,
    pub has_nested_comments: bool,
    /// Those that start with the same characters have the longest first.
    pub strings: &'static [Quote],
    /// Letters that can be in front of a string.
    pub prefixes: &'static [&'static str],
    /// `'a`, `'a'`, `r#"…"#` and `#[…]`.
    pub is_rust: bool,
    /// `name!(…)`.
    pub has_macros: bool,
    /// `[[…]]` and `--[[…]]`.
    pub is_lua: bool,
    /// `R"x(…)x"`.
    pub has_raw_strings: bool,
    /// `<<END`.
    pub has_heredocs: bool,
    /// `/…/`.
    pub has_regexes: bool,
    /// `<Name a="b">` as a value.
    pub has_tags: bool,
    /// `#include` and others at the start of a line.
    pub has_directives: bool,
    /// `@name`.
    pub has_decorators: bool,
    /// What variables start with, such as `$` in `$name`.
    pub variables: &'static [u8],
    /// `:name`.
    pub has_symbols: bool,
    /// Names can end with `?` or `!`.
    pub has_marked_names: bool,
    /// `name: value`.
    pub has_keys: bool,
    /// `"name": value`.
    pub has_quoted_keys: bool,
    /// `a->b` is like `a.b`.
    pub has_arrows: bool,
}

/// A language without anything, to start from.
pub(crate) const PLAIN: Syntax = Syntax {
    words: &[],
    ignores_case: false,
    line_comments: &[],
    comment: None,
    has_nested_comments: false,
    strings: &[],
    prefixes: &[],
    is_rust: false,
    has_macros: false,
    is_lua: false,
    has_raw_strings: false,
    has_heredocs: false,
    has_regexes: false,
    has_tags: false,
    has_directives: false,
    has_decorators: false,
    variables: &[],
    has_symbols: false,
    has_marked_names: false,
    has_keys: false,
    has_quoted_keys: false,
    has_arrows: false,
};

/// A kind of string.
pub(crate) struct Quote {
    pub open: &'static str,
    pub close: &'static str,
    /// The character that gives the next one another meaning.
    pub escape: Option<u8>,
    /// It can go on in the next line.
    pub has_lines: bool,
    /// The end twice stands for itself, such as `''`.
    pub doubles: bool,
    /// What starts code inside the string, such as `${`. Empty if there's none.
    pub insert: &'static str,
    pub kind: Kind,
}

pub(crate) const DOUBLE: Quote = Quote {
    open: "\"",
    close: "\"",
    escape: Some(b'\\'),
    has_lines: false,
    doubles: false,
    insert: "",
    kind: Kind::String,
};

pub(crate) const SINGLE: Quote = Quote {
    open: "'",
    close: "'",
    ..DOUBLE
};

pub(crate) const BACKTICK: Quote = Quote {
    open: "`",
    close: "`",
    has_lines: true,
    ..DOUBLE
};

pub(crate) const TRIPLE: Quote = Quote {
    open: "\"\"\"",
    close: "\"\"\"",
    has_lines: true,
    ..DOUBLE
};

/// The words that a language knows, separated by spaces.
pub(crate) type Lists = &'static [(Kind, &'static str)];

/// The same, prepared for looking them up. That happens at the first use.
pub(crate) struct Words(OnceLock<HashMap<&'static str, Kind>>);

impl Words {
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The lists have to be the same each time.
    pub fn find(&self, lists: Lists, word: &str) -> Option<Kind> {
        let all = self.0.get_or_init(|| {
            let lists = lists.iter();
            let words = lists.flat_map(|(kind, words)| words.split(' ').map(|word| (word, *kind)));
            words.collect()
        });
        all.get(word).copied()
    }
}

/// After these, the next name is the one of a function.
const FUNCTIONS: &[&str] = &[
    "def",
    "defmacro",
    "defp",
    "fn",
    "fun",
    "func",
    "function",
    "macro",
    "proc",
    "procedure",
    "sub",
];

/// After these, it's the one of a type.
const TYPES: &[&str] = &[
    "actor",
    "class",
    "data",
    "enum",
    "extension",
    "interface",
    "message",
    "new",
    "newtype",
    "object",
    "protocol",
    "record",
    "service",
    "struct",
    "trait",
    "type",
    "typealias",
    "union",
];

/// What came before, as far as it matters for what follows.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    /// A value can start here, so `/` starts a regular expression.
    Start,
    /// A value has just ended, so `/` divides it.
    Value,
    Dot,
}

pub(crate) fn line(
    syntax: &Syntax,
    words: &Words,
    text: &str,
    place: &mut Place,
    spans: &mut Spans,
) {
    let mut lexer = Lexer {
        syntax,
        words,
        scan: Scan::new(text),
        place: *place,
        spans,
        before: Before::Start,
        expected: None,
        heredoc: None,
        is_key: false,
        is_end_tag: false,
        has_no_regex: false,
    };
    lexer.run();
    *place = lexer.place;
}

struct Lexer<'a> {
    syntax: &'a Syntax,
    words: &'a Words,
    scan: Scan<'a>,
    place: Place,
    spans: &'a mut Spans,
    before: Before,
    /// What the next name is.
    expected: Option<Kind>,
    /// The word that ends the text which starts in the next line.
    heredoc: Option<u32>,
    /// The current string is the name of a value.
    is_key: bool,
    /// The current tag ends an element.
    is_end_tag: bool,
    /// There are no more regular expressions in this line.
    has_no_regex: bool,
}

impl Lexer<'_> {
    fn run(&mut self) {
        if self.syntax.has_directives && self.place.inside == Inside::Nothing {
            self.directive();
        }
        while let Some(byte) = self.scan.byte() {
            match self.place.inside {
                Inside::Comment { depth } => self.comment(depth),
                Inside::String { quote } => self.string(quote),
                Inside::Marked { marks, kind } => self.marked(marks, kind),
                Inside::Until { word, kind } => self.until(word, kind),
                Inside::Tag | Inside::TagValue { .. } => self.tag(),
                _ => self.code(byte),
            }
        }
        let ends_here = |quote: u8| {
            let quote = self.syntax.strings.get(usize::from(quote));
            quote.is_none_or(|quote| !quote.has_lines)
        };
        if let Inside::String { quote } = self.place.inside
            && ends_here(quote)
        {
            self.place.inside = Inside::Nothing;
        }
        while let Some(last) = self.place.inserts.last()
            && last.quote.is_some_and(ends_here)
        {
            self.place.inserts.pop();
        }
        if let Some(word) = self.heredoc {
            let kind = Until::Line;
            self.place.inside = Inside::Until { word, kind };
        }
    }

    fn add(&mut self, start: usize, kind: Kind) {
        add(self.spans, start..self.scan.at, kind);
    }

    fn directive(&mut self) {
        self.scan.skip_spaces();
        let start = self.scan.at;
        if !self.scan.take("#") {
            return;
        }
        self.scan.skip_spaces();
        let name = self.scan.word();
        self.add(start, Kind::Attribute);
        self.scan.skip_spaces();
        let start = self.scan.at;
        if matches!(name, "include" | "import") && self.scan.take("<") {
            self.scan.skip_while(|byte| byte != b'>');
            self.scan.take(">");
            self.add(start, Kind::String);
        }
    }

    fn comment(&mut self, mut depth: u8) {
        let (open, close) = self.syntax.comment.unwrap_or(("/*", "*/"));
        let start = self.scan.at;
        self.place.inside = Inside::Nothing;
        let special = [open.bytes().next(), close.bytes().next()];
        while !self.scan.is_done() {
            self.scan.skip_while(|byte| !special.contains(&Some(byte)));
            if self.scan.take(close) {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return self.add(start, Kind::Comment);
                }
            } else if self.syntax.has_nested_comments && self.scan.take(open) {
                depth = depth.saturating_add(1);
            } else {
                self.scan.skip_char();
            }
        }
        self.add(start, Kind::Comment);
        self.place.inside = Inside::Comment { depth };
    }

    fn string(&mut self, number: u8) {
        let Some(quote) = self.syntax.strings.get(usize::from(number)) else {
            self.place.inside = Inside::Nothing;
            return;
        };
        let kind = match self.is_key {
            true => Kind::Property,
            false => quote.kind,
        };
        let special = [
            quote.escape,
            quote.insert.bytes().next(),
            quote.close.bytes().next(),
        ];
        let mut start = self.scan.at;
        loop {
            self.scan.skip_while(|byte| !special.contains(&Some(byte)));
            if self.scan.is_done() {
                return self.add(start, kind);
            }
            let end = self.scan.at;
            if !quote.insert.is_empty() && self.scan.take(quote.insert) {
                // `{{` is only a bracket.
                let is_bracket = quote.insert == "{" && self.scan.take("{");
                if !is_bracket && !self.place.inserts.push(Some(number)) {
                    continue;
                }
                add(self.spans, start..end, kind);
                self.add(end, Kind::Escape);
                start = self.scan.at;
                if !is_bracket {
                    self.place.inside = Inside::Nothing;
                    self.before = Before::Start;
                    return;
                }
            } else if self.scan.byte() == quote.escape {
                add(self.spans, start..end, kind);
                self.scan.escape();
                self.add(end, Kind::Escape);
                start = self.scan.at;
            } else if self.scan.take(quote.close) {
                if quote.doubles && self.scan.take(quote.close) {
                    continue;
                }
                self.add(start, kind);
                self.place.inside = Inside::Nothing;
                self.before = Before::Value;
                self.is_key = false;
                return;
            } else {
                self.scan.skip_char();
            }
        }
    }

    /// `"##` or `]==]`.
    fn marked(&mut self, marks: u8, kind: Marked) {
        let (first, mark, last, color) = match kind {
            Marked::RustString => (b'"', b'#', None, Kind::String),
            Marked::LuaString => (b']', b'=', Some(b']'), Kind::String),
            Marked::LuaComment => (b']', b'=', Some(b']'), Kind::Comment),
        };
        let start = self.scan.at;
        while !self.scan.is_done() {
            self.scan.skip_while(|byte| byte != first);
            if self.scan.is_done() {
                break;
            }
            self.scan.at += 1;
            let marks = usize::from(marks);
            let has_marks = (0..marks).all(|ahead| self.scan.peek(ahead) == Some(mark));
            if has_marks && (last.is_none() || self.scan.peek(marks) == last) {
                self.scan.at += marks + usize::from(last.is_some());
                self.place.inside = Inside::Nothing;
                self.before = Before::Value;
                break;
            }
        }
        self.add(start, color);
    }

    fn until(&mut self, word: u32, kind: Until) {
        let start = self.scan.at;
        let mut is_over = false;
        match kind {
            Until::Line => {
                self.scan.skip_spaces();
                let end = self.scan.word();
                is_over = hash(end) == word
                    && self
                        .scan
                        .byte()
                        .is_none_or(|next| b";,).\r".contains(&next));
                if !is_over {
                    self.scan.skip_rest();
                }
            }
            Until::Parenthesis => {
                while !is_over && !self.scan.is_done() {
                    self.scan.skip_while(|byte| byte != b')');
                    if self.scan.take(")") {
                        let end = self.scan.skip_while(|byte| byte != b'"' && byte != b')');
                        is_over = hash(end) == word && self.scan.take("\"");
                    }
                }
            }
        }
        self.add(start, Kind::String);
        if is_over {
            self.place.inside = Inside::Nothing;
            self.before = Before::Value;
        }
    }

    fn tag(&mut self) {
        let tags = Tags::InCode;
        let is_over = markup::tag(&mut self.scan, &mut self.place, self.spans, tags);
        if is_over && !self.is_end_tag {
            // Ordinary text, where an apostrophe doesn't start a string.
            self.scan.skip_while(|byte| byte != b'<' && byte != b'{');
        }
        self.before = Before::Start;
    }

    fn code(&mut self, byte: u8) {
        self.place.inside = Inside::Nothing;
        if is_space(byte) {
            return self.scan.skip_spaces();
        }
        if self.starts_comment() || self.starts_string(byte) {
            return;
        }
        if !is_word(byte) {
            self.expected = None;
        }
        let start = self.scan.at;
        let next = self.scan.peek(1);
        let is_name = |byte: Option<u8>| byte.is_some_and(|it| is_word(it) && !it.is_ascii_digit());
        match byte {
            b'0'..=b'9' => {
                // In `a.0.1`, it isn't one number.
                match self.before {
                    Before::Dot => _ = self.scan.word(),
                    _ => self.scan.number(),
                }
                self.add(start, Kind::Number);
                self.before = Before::Value;
            }
            _ if is_word(byte) => self.word(),
            b'.' if next.is_some_and(|next| next.is_ascii_digit())
                && self.before == Before::Start =>
            {
                self.scan.number();
                self.add(start, Kind::Number);
                self.before = Before::Value;
            }
            b'.' => {
                self.before = match self.scan.skip_while(|byte| byte == b'.') {
                    "." => Before::Dot,
                    _ => Before::Start,
                };
            }
            b'-' if self.syntax.has_arrows && next == Some(b'>') => {
                self.scan.at += 2;
                // In `auto name() -> int`, it's something else.
                self.before = match self.scan.byte().is_some_and(is_space) {
                    true => Before::Start,
                    false => Before::Dot,
                };
            }
            b'@' if self.syntax.has_decorators && is_name(next) => {
                self.scan.at += 1;
                self.scan.skip_while(|byte| is_word(byte) || byte == b'.');
                self.add(start, Kind::Attribute);
            }
            _ if self.syntax.variables.contains(&byte)
                && (is_name(next) || matches!(next, Some(b'{' | b'(' | b'@'))) =>
            {
                variable(&mut self.scan);
                self.add(start, Kind::Variable);
                self.before = Before::Value;
            }
            b':' if self.syntax.has_symbols => {
                self.scan.at += 1;
                if self.scan.take(":") || !is_name(self.scan.byte()) {
                    self.before = Before::Start;
                    return;
                }
                self.scan.word();
                self.add(start, Kind::Constant);
                self.before = Before::Value;
            }
            b'#' if self.syntax.is_rust && matches!(next, Some(b'[' | b'!')) => {
                self.attribute();
            }
            b'\'' if self.syntax.is_rust => self.quote_in_rust(start),
            b'/' if self.syntax.has_regexes
                && self.before == Before::Start
                && !self.has_no_regex =>
            {
                self.regex();
            }
            b'<' if self.syntax.has_tags
                && (next == Some(b'/')
                    || self.before == Before::Start && (is_name(next) || next == Some(b'>'))) =>
            {
                self.place.inside = Inside::Tag;
                self.is_end_tag = markup::open(&mut self.scan, self.spans);
            }
            b'{' | b'}' | b'(' | b')' => self.bracket(byte),
            _ => {
                self.scan.skip_char();
                self.before = match byte {
                    b']' => Before::Value,
                    _ => Before::Start,
                };
            }
        }
    }

    fn starts_comment(&mut self) -> bool {
        let start = self.scan.at;
        if self.syntax.is_lua && self.scan.take("--") {
            if let Some(marks) = self.long_bracket() {
                let kind = Marked::LuaComment;
                self.place.inside = Inside::Marked { marks, kind };
            } else {
                self.scan.skip_rest();
            }
            self.add(start, Kind::Comment);
            return true;
        }
        let mut comments = self.syntax.line_comments.iter();
        if comments.any(|comment| self.scan.starts_with(comment)) {
            self.scan.skip_rest();
            self.add(start, Kind::Comment);
            return true;
        }
        if let Some((open, _)) = self.syntax.comment
            && self.scan.take(open)
        {
            self.add(start, Kind::Comment);
            self.place.inside = Inside::Comment { depth: 1 };
            return true;
        }
        false
    }

    /// Goes behind `[==[`, and returns the number of `=`.
    fn long_bracket(&mut self) -> Option<u8> {
        let rest = self.scan.rest().strip_prefix('[')?;
        let marks = rest.bytes().take_while(|byte| *byte == b'=').count();
        rest[marks..].strip_prefix('[')?;
        self.scan.at += marks + 2;
        u8::try_from(marks).ok()
    }

    fn starts_string(&mut self, byte: u8) -> bool {
        let start = self.scan.at;
        if self.syntax.is_lua && byte == b'[' {
            let Some(marks) = self.long_bracket() else {
                return false;
            };
            self.add(start, Kind::String);
            let kind = Marked::LuaString;
            self.place.inside = Inside::Marked { marks, kind };
            return true;
        }
        if self.syntax.has_heredocs && byte == b'<' && self.starts_heredoc() {
            return true;
        }
        let mut quotes = self.syntax.strings.iter();
        let Some(number) = quotes.position(|quote| self.scan.take(quote.open)) else {
            return false;
        };
        self.open_string(start, number);
        true
    }

    fn open_string(&mut self, start: usize, number: usize) {
        let quote = &self.syntax.strings[number];
        self.is_key = self.syntax.has_quoted_keys && self.is_quoted_key(quote);
        self.add(
            start,
            match self.is_key {
                true => Kind::Property,
                false => quote.kind,
            },
        );
        let quote = u8::try_from(number).unwrap_or_default();
        self.place.inside = Inside::String { quote };
    }

    /// Whether a `:` follows after the end of the string.
    fn is_quoted_key(&self, quote: &Quote) -> bool {
        let mut rest = Scan::new(self.scan.rest());
        while !rest.is_done() {
            if rest.take(quote.close) {
                return rest.next_visible() == Some(b':');
            }
            if rest.byte() == quote.escape {
                rest.at += 1;
            }
            rest.skip_char();
        }
        false
    }

    /// `<<END`, `<<-END`, `<<~END` or `<<<'END'`. The text starts in the next line.
    fn starts_heredoc(&mut self) -> bool {
        let start = self.scan.at;
        let rest = self.scan.rest();
        let Some(word) = rest.strip_prefix("<<") else {
            return false;
        };
        let word = word.strip_prefix(['<', '-', '~']).unwrap_or(word);
        let word = word.strip_prefix(['"', '\'']).unwrap_or(word);
        let length = word.bytes().take_while(|byte| is_word(*byte)).count();
        let (word, after) = word.split_at(length);
        // Otherwise it's more likely `1 << n`.
        if !word.starts_with(|first: char| first.is_ascii_uppercase()) {
            return false;
        }
        let after = after.strip_prefix(['"', '\'']).unwrap_or(after);
        self.scan.at += rest.len() - after.len();
        self.add(start, Kind::String);
        self.heredoc = Some(hash(word));
        self.before = Before::Value;
        true
    }

    fn word(&mut self) {
        let start = self.scan.at;
        let word = self.scan.word();
        if self.is_prefix(start, word) {
            return;
        }
        if self.syntax.has_marked_names
            && matches!(self.scan.byte(), Some(b'?' | b'!'))
            && self.scan.peek(1) != Some(b'=')
        {
            self.scan.at += 1;
        }
        let expected = self.expected.take();
        let lists = self.syntax.words;
        let known = match self.syntax.ignores_case {
            true => self.words.find(lists, &lower(word)),
            false => self.words.find(lists, word),
        };
        let next = self.scan.next_visible();
        let is_key =
            self.syntax.has_keys && self.scan.starts_with(":") && !self.scan.starts_with("::");
        let is_known = match self.before {
            Before::Dot => matches!(word, "await" | "class"),
            _ => !is_key || word == "default",
        };
        let known = known.filter(|_| is_known);
        let kind = match (known, self.before) {
            (Some(kind), _) => Some(kind),
            (None, Before::Dot) if next == Some(b'(') => Some(Kind::Function),
            (None, Before::Dot) => Some(Kind::Property),
            _ if expected.is_some() => expected,
            _ if self.syntax.has_macros
                && self.scan.byte() == Some(b'!')
                && self.scan.peek(1) != Some(b'=') =>
            {
                self.scan.at += 1;
                Some(Kind::Function)
            }
            _ if next == Some(b'(') => Some(Kind::Function),
            _ if is_loud(word) => Some(Kind::Constant),
            _ if word.starts_with(|first: char| first.is_ascii_uppercase()) => Some(Kind::Type),
            _ if is_key => Some(Kind::Property),
            _ => None,
        };
        if let Some(kind) = kind {
            self.add(start, kind);
        }
        self.before = Before::Value;
        if known == Some(Kind::Keyword) {
            self.before = Before::Start;
            if FUNCTIONS.contains(&word) {
                self.expected = Some(Kind::Function);
            } else if TYPES.contains(&word) {
                self.expected = Some(Kind::Type);
            }
        }
    }

    /// Whether these are only the letters in front of a string. Then it starts here.
    fn is_prefix(&mut self, start: usize, word: &str) -> bool {
        let next = self.scan.byte();
        if self.syntax.is_rust && word == "b" && next == Some(b'\'') {
            self.quote_in_rust(start);
            return true;
        }
        if self.syntax.is_rust && matches!(word, "r" | "br" | "cr") {
            let rest = self.scan.rest();
            let marks = rest.bytes().take_while(|byte| *byte == b'#').count();
            if rest[marks..].starts_with('"')
                && let Ok(number) = u8::try_from(marks)
            {
                self.scan.at += marks + 1;
                self.add(start, Kind::String);
                self.place.inside = Inside::Marked {
                    marks: number,
                    kind: Marked::RustString,
                };
                return true;
            }
        }
        if !matches!(next, Some(b'"' | b'\'')) {
            return false;
        }
        if self.syntax.has_raw_strings && word.ends_with('R') && self.scan.take("\"") {
            let end = self.scan.skip_while(|byte| byte != b'(' && byte != b'"');
            self.scan.take("(");
            self.add(start, Kind::String);
            self.place.inside = Inside::Until {
                word: hash(end),
                kind: Until::Parenthesis,
            };
            return true;
        }
        if !self.syntax.prefixes.contains(&word) {
            return false;
        }
        let mut quotes = self.syntax.strings.iter();
        let Some(number) = quotes.position(|quote| self.scan.take(quote.open)) else {
            return false;
        };
        self.open_string(start, number);
        true
    }

    /// `#[…]`, as far as it's in this line.
    fn attribute(&mut self) {
        let start = self.scan.at;
        let mut open = 0_u32;
        while let Some(byte) = self.scan.byte() {
            self.scan.skip_char();
            match byte {
                b'[' => open += 1,
                b']' if open <= 1 => break,
                b']' => open -= 1,
                _ => {}
            }
        }
        self.add(start, Kind::Attribute);
    }

    /// `'a'` or `'a`.
    fn quote_in_rust(&mut self, start: usize) {
        self.scan.at += 1;
        if self.scan.byte() == Some(b'\\') {
            self.scan.escape();
            self.scan.take("'");
            self.add(start, Kind::String);
            self.before = Before::Value;
            return;
        }
        let after = self.scan.at;
        self.scan.skip_char();
        if self.scan.take("'") {
            self.add(start, Kind::String);
            self.before = Before::Value;
            return;
        }
        self.scan.at = after;
        self.scan.word();
        self.add(start, Kind::Attribute);
    }

    /// `/…/`, or only a `/` if there's no end in this line.
    fn regex(&mut self) {
        let start = self.scan.at;
        self.scan.at += 1;
        let mut is_in_class = false;
        while let Some(byte) = self.scan.byte() {
            match byte {
                b'\\' => self.scan.at += 1,
                b'[' => is_in_class = true,
                b']' => is_in_class = false,
                b'/' if !is_in_class => {
                    self.scan.at += 1;
                    self.scan.word();
                    self.add(start, Kind::String);
                    self.before = Before::Value;
                    return;
                }
                _ => {}
            }
            self.scan.skip_char();
        }
        self.has_no_regex = true;
        self.scan.at = start + 1;
        self.before = Before::Start;
    }

    fn bracket(&mut self, byte: u8) {
        let start = self.scan.at;
        self.scan.at += 1;
        let is_open = matches!(byte, b'{' | b'(');
        self.before = match is_open {
            true => Before::Start,
            false => Before::Value,
        };
        let Some(insert) = self.place.inserts.last() else {
            // In front of a tag or a regular expression, there's a statement more often.
            if byte == b'}' {
                self.before = Before::Start;
            }
            return;
        };
        let quote = insert.quote;
        let quotes = &self.syntax.strings;
        let text = quote.and_then(|quote| quotes.get(usize::from(quote)));
        let is_round = text.is_some_and(|quote| quote.insert.ends_with('('));
        if is_round != matches!(byte, b'(' | b')') {
            return;
        }
        if is_open {
            insert.open = insert.open.saturating_add(1);
        } else if insert.open > 0 {
            insert.open -= 1;
        } else {
            self.place.inserts.pop();
            self.place.inside = match quote {
                Some(quote) => Inside::String { quote },
                None => Inside::Tag,
            };
            if quote.is_some() {
                self.add(start, Kind::Escape);
            }
        }
    }
}

/// Goes behind `$name`, `${name}` or `$(name)`.
pub(crate) fn variable(scan: &mut Scan) {
    scan.at += 1;
    // Ruby has `@@name`.
    scan.take("@");
    let close = match scan.byte() {
        Some(b'{') => b'}',
        Some(b'(') => b')',
        _ => {
            scan.word();
            return;
        }
    };
    scan.skip_while(|byte| byte != close);
    if !scan.is_done() {
        scan.at += 1;
    }
}

pub(crate) fn lower(word: &str) -> Cow<'_, str> {
    match word.bytes().any(|byte| byte.is_ascii_uppercase()) {
        true => word.to_ascii_lowercase().into(),
        false => word.into(),
    }
}

/// Like `MAX_SIZE`.
fn is_loud(word: &str) -> bool {
    let letters = word.bytes().filter(u8::is_ascii_uppercase).count();
    let others = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
    letters >= 2 && word.bytes().all(others)
}
