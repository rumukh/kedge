//! Commands: bash, PowerShell, batch files, and what's copied from a terminal. Also build files
//! that have commands in them.

use crate::{
    Inside, Kind, Language, Place, Spans, State, Until, add,
    code::{self, Lists, Words, lower, variable},
    guest,
    scan::{Scan, hash, is_space, is_word},
    syntaxes,
};

/// The kinds of strings, for [`Inside::String`].
const DOUBLE: u8 = 0;
const SINGLE: u8 = 1;
const HERE_DOUBLE: u8 = 2;
const HERE_SINGLE: u8 = 3;

/// The next word is one of these.
#[derive(Clone, Copy, PartialEq)]
enum Expected {
    Command,
    /// The name of a variable, because the command declares some.
    Name,
    Argument,
}

struct Shell<'a> {
    scan: Scan<'a>,
    place: Place,
    spans: &'a mut Spans,
    expected: Expected,
    heredoc: Option<u32>,
}

impl<'a> Shell<'a> {
    fn new(text: &'a str, place: Place, spans: &'a mut Spans) -> Self {
        let expected = match place.inside {
            Inside::Arguments | Inside::String { .. } => Expected::Argument,
            _ => Expected::Command,
        };
        Self {
            scan: Scan::new(text),
            place,
            spans,
            expected,
            heredoc: None,
        }
    }

    fn add(&mut self, start: usize, kind: Kind) {
        add(self.spans, start..self.scan.at, kind);
    }

    /// Whether what's here belongs to something directly in front of it.
    fn is_attached(&self) -> bool {
        let before = self.scan.text.as_bytes()[..self.scan.at].last();
        before.is_some_and(|byte| !is_space(*byte))
    }

    fn open(&mut self, length: usize, quote: u8) {
        let start = self.scan.at;
        self.scan.at += length;
        self.add(start, Kind::String);
        self.place.inside = Inside::String { quote };
        // `A="b" command`
        if !self.scan.text[..start].ends_with('=') {
            self.expected = Expected::Argument;
        }
    }

    /// Ends `$(…)` in a string.
    fn close_bracket(&mut self) {
        let start = self.scan.at;
        self.scan.at += 1;
        let Some(insert) = self.place.inserts.last() else {
            return;
        };
        if insert.open > 0 {
            insert.open -= 1;
            return;
        }
        let quote = insert.quote.unwrap_or(DOUBLE);
        self.place.inserts.pop();
        self.place.inside = Inside::String { quote };
        self.add(start, Kind::Escape);
        self.expected = Expected::Argument;
    }

    fn open_bracket(&mut self) {
        self.scan.at += 1;
        if let Some(insert) = self.place.inserts.last() {
            insert.open = insert.open.saturating_add(1);
        }
        self.expected = Expected::Command;
    }

    /// Text in which `$name` and `$(…)` stand for something. `escape` gives the next character
    /// another meaning.
    fn double(&mut self, quote: u8, escape: u8) {
        let kind = Kind::String;
        let mut start = self.scan.at;
        loop {
            self.scan
                .skip_while(|byte| byte != escape && byte != b'$' && byte != b'"');
            let end = self.scan.at;
            let Some(byte) = self.scan.byte() else {
                return self.add(start, kind);
            };
            if byte == b'"' {
                self.scan.at += 1;
                let is_doubled = escape == b'`' && self.scan.take("\"");
                if quote == HERE_DOUBLE || is_doubled {
                    continue;
                }
                self.add(start, kind);
                self.place.inside = Inside::Nothing;
                return;
            }
            add(self.spans, start..end, kind);
            if byte == escape {
                self.scan.at += 1;
                self.scan.skip_char();
                self.add(end, Kind::Escape);
            } else if self.scan.starts_with("$(") && self.place.inserts.push(Some(quote)) {
                self.scan.at += 2;
                self.add(end, Kind::Escape);
                self.place.inside = Inside::Nothing;
                self.expected = Expected::Command;
                return;
            } else {
                variable(&mut self.scan);
                self.add(end, Kind::Variable);
            }
            start = self.scan.at;
        }
    }

    fn single(&mut self, doubles: bool) {
        let start = self.scan.at;
        loop {
            self.scan.skip_while(|byte| byte != b'\'');
            if !self.scan.take("'") {
                break;
            }
            if !(doubles && self.scan.take("'")) {
                self.place.inside = Inside::Nothing;
                break;
            }
        }
        self.add(start, Kind::String);
    }
}

/// Also for other shells of its kind.
pub(crate) fn bash(text: &str, place: &mut Place, spans: &mut Spans) {
    let mut shell = Shell::new(text, *place, spans);
    if place.inside == Inside::Arguments {
        shell.place.inside = Inside::Nothing;
    }
    if let Inside::Until { word, .. } = place.inside {
        if hash(text.trim()) == word {
            place.inside = Inside::Nothing;
        }
        return add(spans, 0..text.len(), Kind::String);
    }
    while let Some(byte) = shell.scan.byte() {
        match shell.place.inside {
            Inside::String { quote: DOUBLE } => shell.double(DOUBLE, b'\\'),
            Inside::String { .. } => shell.single(false),
            _ => shell.bash(byte),
        }
    }
    let marks = text.bytes().rev().take_while(|byte| *byte == b'\\').count();
    if marks % 2 == 1
        && shell.place.inside == Inside::Nothing
        && shell.expected != Expected::Command
    {
        shell.place.inside = Inside::Arguments;
    }
    if let Some(word) = shell.heredoc {
        let kind = Until::Line;
        shell.place.inside = Inside::Until { word, kind };
    }
    *place = shell.place;
}

/// Commands that run another one.
const RUNNERS: &[&str] = &[
    "builtin", "command", "env", "exec", "nohup", "sudo", "time", "xargs",
];

impl Shell<'_> {
    fn bash(&mut self, byte: u8) {
        self.place.inside = Inside::Nothing;
        let start = self.scan.at;
        match byte {
            _ if is_space(byte) => self.scan.skip_spaces(),
            b'#' if !self.is_attached() => {
                self.scan.skip_rest();
                self.add(start, Kind::Comment);
            }
            b'"' => self.open(1, DOUBLE),
            b'\'' => self.open(1, SINGLE),
            b'$' if self.scan.peek(1) == Some(b'\'') => self.open(2, SINGLE),
            b'$' if self.scan.peek(1) == Some(b'(') && !is_variable(self.scan.rest()) => {
                self.scan.at += 1;
                self.open_bracket();
            }
            b'$' => {
                match self.scan.peek(1) {
                    Some(b'?' | b'!' | b'@' | b'*' | b'#' | b'$' | b'-') => self.scan.at += 2,
                    _ => variable(&mut self.scan),
                }
                self.add(start, Kind::Variable);
                self.expected = Expected::Argument;
            }
            b'(' => self.open_bracket(),
            b')' => {
                self.expected = Expected::Command;
                self.close_bracket();
            }
            b'&' if self.scan.peek(1) == Some(b'>') => self.scan.at += 2,
            // A pattern of `case` follows.
            b';' if self.scan.peek(1) == Some(b';') => {
                self.scan.at += 2;
                self.expected = Expected::Argument;
            }
            b'|' | b'&' | b';' | b'`' => {
                self.scan.at += 1;
                self.expected = Expected::Command;
            }
            b'>' => {
                self.scan.skip_while(|byte| byte == b'>');
                self.scan.take("&");
            }
            b'<' => self.less(),
            _ => self.bash_word(),
        }
    }

    /// `<`, `<<<` or `<<END`.
    fn less(&mut self) {
        let start = self.scan.at;
        let marks = self.scan.skip_while(|byte| byte == b'<').len();
        if marks != 2 {
            return;
        }
        self.scan.take("-");
        self.scan.skip_spaces();
        self.scan
            .skip_while(|byte| matches!(byte, b'"' | b'\'' | b'\\'));
        let word = self.scan.word();
        if word.is_empty() {
            return;
        }
        self.scan.skip_while(|byte| matches!(byte, b'"' | b'\''));
        self.add(start, Kind::String);
        self.heredoc = Some(hash(word));
    }

    fn bash_word(&mut self) {
        let start = self.scan.at;
        while let Some(byte) = self.scan.byte() {
            if is_space(byte) || b"\"'`$;|&()<>".contains(&byte) {
                break;
            }
            self.scan.at += usize::from(byte == b'\\');
            self.scan.skip_char();
        }
        let word = &self.scan.text[start..self.scan.at];
        // Brackets around commands, and a line that goes on.
        if matches!(word, "{" | "\\") {
            return;
        }
        let name = word.split('=').next().unwrap_or(word);
        let is_name = {
            let name = name.trim_end_matches('+');
            let is_word = name.bytes().all(is_word);
            is_word && name.starts_with(|first: char| !first.is_ascii_digit())
        };
        let assigns = is_name && name.len() < word.len();
        match self.expected {
            Expected::Command | Expected::Name if assigns => {
                add(self.spans, start..start + name.len(), Kind::Variable);
                // A list, not commands.
                if word.ends_with('=') && self.scan.take("(") {
                    self.expected = Expected::Argument;
                }
            }
            Expected::Name if is_name => self.add(start, Kind::Variable),
            Expected::Command => {
                let (kind, expected) = match word {
                    "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "!"
                    | "function" => (Kind::Keyword, Expected::Command),
                    "for" | "case" | "select" | "fi" | "done" | "esac" | "in" | "[[" | "return"
                    | "break" | "continue" | "exit" => (Kind::Keyword, Expected::Argument),
                    "}" => {
                        self.expected = Expected::Argument;
                        return;
                    }
                    "export" | "local" | "declare" | "readonly" | "typeset" | "unset" => {
                        (Kind::Keyword, Expected::Name)
                    }
                    _ if RUNNERS.contains(&word) => (Kind::Function, Expected::Command),
                    _ => (Kind::Function, Expected::Argument),
                };
                self.add(start, kind);
                self.expected = expected;
            }
            _ => self.argument(start, word),
        }
    }

    /// An option, a number or anything else.
    fn argument(&mut self, start: usize, word: &str) {
        if word.starts_with('-') && word.len() > 1 {
            let end = word.find(['=', ':']).unwrap_or(word.len());
            add(self.spans, start..start + end, Kind::Attribute);
        } else if word.bytes().all(|byte| byte.is_ascii_digit()) {
            self.add(start, Kind::Number);
        } else if matches!(word, "]]" | "esac") {
            self.add(start, Kind::Keyword);
        } else if word == "in" {
            // `for name in …`
            let before = self.scan.text[..start].trim_start();
            if before.starts_with("for ") || before.starts_with("case ") {
                self.add(start, Kind::Keyword);
            }
        }
    }
}

/// Whether this is `$(NAME)`, as in a makefile, and not a command.
fn is_variable(rest: &str) -> bool {
    let after = rest[2..].trim_start_matches(|part: char| part.is_ascii_uppercase() || part == '_');
    after.len() < rest.len() - 2 && after.starts_with(')')
}

static POWERSHELL: Words = Words::new();
const POWERSHELL_WORDS: Lists = &[(
    Kind::Keyword,
    "begin break catch class clean continue data default do dynamicparam else elseif end enum exit \
     filter finally for foreach function hidden if in param process return static switch throw trap \
     try until using var while",
)];

static OPERATORS: Words = Words::new();
const OPERATOR_WORDS: Lists = &[(
    Kind::Keyword,
    "and as band bnot bor bxor ccontains ceq cge cgt cle clike clt cmatch cne cnotcontains cnotin \
     cnotlike cnotmatch contains creplace csplit eq f ge gt icontains ieq ige igt ile ilike ilt \
     imatch in ine inotcontains inotlike inotmatch ireplace is isnot isplit join le like lt match \
     ne not notcontains notin notlike notmatch or replace shl shr split xor",
)];

pub(crate) fn powershell(text: &str, place: &mut Place, spans: &mut Spans) {
    let mut shell = Shell::new(text, *place, spans);
    while let Some(byte) = shell.scan.byte() {
        match shell.place.inside {
            Inside::Comment { .. } => {
                let start = shell.scan.at;
                match shell.scan.rest().find("#>") {
                    Some(end) => {
                        shell.scan.at += end + 2;
                        shell.place.inside = Inside::Nothing;
                    }
                    None => shell.scan.skip_rest(),
                }
                shell.add(start, Kind::Comment);
            }
            // Their end is always at the start of a line.
            Inside::String {
                quote: HERE_DOUBLE | HERE_SINGLE,
            } if shell.scan.at == 0 && matches!(text.get(..2), Some("\"@" | "'@")) => {
                shell.scan.at = 2;
                shell.add(0, Kind::String);
                shell.place.inside = Inside::Nothing;
                shell.expected = Expected::Argument;
            }
            Inside::String { quote: HERE_SINGLE } => {
                let start = shell.scan.at;
                shell.scan.skip_rest();
                shell.add(start, Kind::String);
            }
            Inside::String { quote: SINGLE } => shell.single(true),
            Inside::String { quote } => shell.double(quote, b'`'),
            _ => shell.powershell(byte),
        }
    }
    if text.ends_with('`') && shell.place.inside == Inside::Nothing {
        shell.place.inside = Inside::Arguments;
    }
    *place = shell.place;
}

impl Shell<'_> {
    fn powershell(&mut self, byte: u8) {
        self.place.inside = Inside::Nothing;
        let start = self.scan.at;
        let next = self.scan.peek(1);
        let before = self.scan.text.as_bytes()[..start].last().copied();
        // Behind a value, as in `$name.Length`.
        let is_member = before.is_some_and(|it| is_word(it) || matches!(it, b')' | b']' | b'}'));
        match byte {
            _ if is_space(byte) => self.scan.skip_spaces(),
            b'#' if before.is_none_or(|it| is_space(it) || b";{}()|,".contains(&it)) => {
                self.scan.skip_rest();
                self.add(start, Kind::Comment);
            }
            b'<' if next == Some(b'#') => {
                self.scan.at += 2;
                self.add(start, Kind::Comment);
                self.place.inside = Inside::Comment { depth: 1 };
            }
            b'"' => self.open(1, DOUBLE),
            b'\'' => self.open(1, SINGLE),
            b'@' if next == Some(b'"') => self.open(2, HERE_DOUBLE),
            b'@' if next == Some(b'\'') => self.open(2, HERE_SINGLE),
            b'@' if next.is_some_and(is_word) => {
                self.scan.at += 1;
                self.scan.word();
                self.add(start, Kind::Variable);
            }
            b'$' if next == Some(b'(') => {
                self.scan.at += 1;
                self.open_bracket();
            }
            b'$' => {
                match next {
                    Some(b'?' | b'$' | b'^') => self.scan.at += 2,
                    _ => variable(&mut self.scan),
                }
                // `$env:Path`
                if self.scan.byte() == Some(b':') && self.scan.peek(1).is_some_and(is_word) {
                    self.scan.at += 1;
                    self.scan.word();
                }
                self.add(start, Kind::Variable);
                self.expected = Expected::Argument;
            }
            b'[' if !is_member && next.is_some_and(|next| next.is_ascii_alphabetic()) => {
                self.scan.skip_while(|byte| {
                    is_word(byte) || matches!(byte, b'[' | b'.' | b',' | b'+' | b' ')
                });
                self.scan.skip_while(|byte| byte == b']');
                self.add(start, Kind::Type);
            }
            b'.' | b':' if is_member && self.is_name_of_member() => {
                self.scan.skip_while(|byte| matches!(byte, b'.' | b':'));
                let start = self.scan.at;
                self.scan.word();
                self.add(
                    start,
                    match self.scan.byte() {
                        Some(b'(') => Kind::Function,
                        _ => Kind::Property,
                    },
                );
            }
            b'-' if next.is_some_and(|next| next.is_ascii_alphabetic()) => {
                self.scan.at += 1;
                let word = self.scan.skip_while(|byte| is_word(byte) || byte == b'-');
                let operator = OPERATORS.find(OPERATOR_WORDS, &lower(word));
                self.add(start, operator.unwrap_or(Kind::Attribute));
                if operator.is_none() {
                    self.expected = Expected::Argument;
                }
            }
            b'(' => self.open_bracket(),
            b')' => {
                self.expected = Expected::Argument;
                self.close_bracket();
            }
            b'|' | b'&' | b';' | b'{' | b'=' | b'}' | b'@' => {
                self.scan.at += 1;
                self.expected = match byte {
                    b'}' => Expected::Argument,
                    _ => Expected::Command,
                };
            }
            b',' | b'[' | b']' | b'<' | b'>' | b'`' => {
                self.scan.at += 1;
                self.expected = Expected::Argument;
            }
            _ => self.powershell_word(),
        }
    }

    /// Whether `.name` or `::name` is here.
    fn is_name_of_member(&self) -> bool {
        let rest = self.scan.rest();
        let name = rest.strip_prefix("::").or(rest.strip_prefix('.'));
        name.is_some_and(|name| {
            name.starts_with(|first: char| first.is_alphabetic() || first == '_')
        })
    }

    fn powershell_word(&mut self) {
        let start = self.scan.at;
        self.scan.skip_char();
        let is_part = |byte| !is_space(byte) && !b"\"'$;|&(){}[],=<>`".contains(&byte);
        self.scan.skip_while(is_part);
        let word = &self.scan.text[start..self.scan.at];
        let keyword = POWERSHELL.find(POWERSHELL_WORDS, &lower(word));
        if self.expected != Expected::Command {
            // `if (…) { … } else { … }`, but not `echo else`.
            let before = self.scan.text[..start].trim_end();
            if word.eq_ignore_ascii_case("in") || before.ends_with(['}', ')', ']']) {
                keyword.inspect(|keyword| self.add(start, *keyword));
            } else {
                self.number_or_argument(start, word);
            }
            return;
        }
        let is_key = self.scan.next_visible() == Some(b'=');
        if word.starts_with(|first: char| first.is_ascii_digit()) {
            self.number_or_argument(start, word);
            self.expected = Expected::Argument;
        } else if is_key && keyword.is_none() {
            // `@{ name = … }`
            self.add(start, Kind::Property);
        } else if let Some(keyword) = keyword {
            // A command can follow after most of them, and the name of a function looks the same.
            self.add(start, keyword);
        } else {
            self.add(start, Kind::Function);
            self.expected = Expected::Argument;
        }
    }

    fn number_or_argument(&mut self, start: usize, word: &str) {
        let digits = word.trim_end_matches(|last: char| last.is_ascii_alphabetic());
        let is_number = |digits: &str| {
            let mut bytes = digits.bytes();
            !digits.is_empty() && bytes.all(|byte| byte.is_ascii_digit() || byte == b'.')
        };
        let is_size = matches!(
            &*lower(&word[digits.len()..]),
            "" | "kb" | "mb" | "gb" | "tb" | "l" | "d"
        );
        if is_number(digits) && is_size {
            self.add(start, Kind::Number);
        } else {
            self.argument(start, word);
        }
    }
}

static BATCH: Words = Words::new();
const BATCH_WORDS: Lists = &[(
    Kind::Keyword,
    "call defined do else endlocal equ errorlevel exist exit for geq goto gtr if in leq lss neq not \
     pause set setlocal shift",
)];

pub(crate) fn batch(text: &str, spans: &mut Spans) {
    let mut scan = Scan::new(text);
    let mut is_command = true;
    scan.skip_spaces();
    scan.take("@");
    let start = scan.at;
    let rest = lower(scan.rest());
    if rest.starts_with("::") || rest == "rem" || rest.starts_with("rem ") {
        return add(spans, start..text.len(), Kind::Comment);
    }
    if rest.starts_with(':') {
        return add(spans, start..text.len(), Kind::Attribute);
    }
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        match byte {
            b'%' | b'!' => {
                scan.at += 1;
                let is_variable = scan.skip_while(|it| is_word(it) || b"~%:=,-*".contains(&it));
                if is_variable.is_empty() && byte == b'!' {
                    continue;
                }
                scan.take("!");
                add(spans, start..scan.at, Kind::Variable);
            }
            b'"' => {
                scan.at += 1;
                scan.skip_while(|byte| byte != b'"');
                scan.take("\"");
                add(spans, start..scan.at, Kind::String);
                is_command = false;
            }
            b'&' | b'|' | b'(' | b')' => {
                scan.at += 1;
                is_command = true;
            }
            b'/' => {
                scan.at += 1;
                scan.word();
                add(spans, start..scan.at, Kind::Attribute);
            }
            _ if is_space(byte) || b"<>=,;^".contains(&byte) => scan.at += 1,
            _ => {
                scan.skip_char();
                let word = {
                    scan.skip_while(|byte| !is_space(byte) && !b"%!\"&|()/<>=,;^".contains(&byte));
                    &text[start..scan.at]
                };
                if let Some(kind) = BATCH.find(BATCH_WORDS, &lower(word)) {
                    add(spans, start..scan.at, kind);
                } else if scan.byte() == Some(b'=') {
                    add(spans, start..scan.at, Kind::Variable);
                } else if word.bytes().all(|byte| byte.is_ascii_digit()) {
                    add(spans, start..scan.at, Kind::Number);
                } else if is_command {
                    add(spans, start..scan.at, Kind::Function);
                    is_command = false;
                }
            }
        }
    }
}

/// What somebody has copied from a terminal. Only lines with a prompt have commands.
pub(crate) fn terminal(text: &str, spans: &mut Spans) {
    let rest = text.trim_start();
    let indent = text.len() - rest.len();
    let prompt = |end: &str| Some(rest.find(end)? + end.len());
    let (length, language) = if rest.starts_with("PS ") || rest.starts_with("PS>") {
        (prompt(">"), Language::PowerShell)
    } else if rest.starts_with("$ ") || rest.starts_with("% ") || rest.starts_with("> ") {
        (Some(1), Language::Bash)
    } else if rest.as_bytes().get(1..3) == Some(b":\\") {
        (prompt(">"), Language::Batch)
    } else {
        // `user@computer:~$ `
        let name = rest.split(' ').next().unwrap_or(rest);
        let is_prompt = name.contains('@') && name.ends_with(['$', '#']);
        (is_prompt.then_some(name.len()), Language::Bash)
    };
    let Some(length) = length else { return };
    let start = indent + length;
    add(spans, indent..start, Kind::Comment);
    guest(
        language,
        &mut Place::default(),
        &text[start..],
        start,
        spans,
    );
}

const INSTRUCTIONS: &[&str] = &[
    "add",
    "arg",
    "cmd",
    "copy",
    "entrypoint",
    "env",
    "expose",
    "from",
    "healthcheck",
    "label",
    "maintainer",
    "onbuild",
    "run",
    "shell",
    "stopsignal",
    "user",
    "volume",
    "workdir",
];

pub(crate) fn docker(text: &str, state: &mut State, spans: &mut Spans) {
    let goes_on = text.trim_end().ends_with('\\');
    if let Some((language, mut place)) = state.guest {
        guest(language, &mut place, text, 0, spans);
        let is_over = !goes_on && !text.trim_start().starts_with('#');
        state.guest = (!is_over).then_some((language, place));
        return;
    }
    let mut scan = Scan::new(text);
    scan.skip_spaces();
    let start = scan.at;
    if scan.starts_with("#") {
        return add(spans, start..text.len(), Kind::Comment);
    }
    let word = scan.word();
    if !INSTRUCTIONS.contains(&&*lower(word)) {
        return;
    }
    add(spans, start..scan.at, Kind::Keyword);
    let mut place = Place::default();
    if !matches!(&*lower(word), "run" | "cmd" | "entrypoint" | "healthcheck") {
        place.inside = Inside::Arguments;
    }
    scan.skip_spaces();
    let language = match scan.byte() {
        Some(b'[') => Language::Json,
        _ => Language::Bash,
    };
    guest(language, &mut place, scan.rest(), scan.at, spans);
    if goes_on && language == Language::Bash {
        state.guest = Some((Language::Bash, place));
    }
}

static MAKE: Words = Words::new();

pub(crate) fn make(text: &str, state: &mut State, spans: &mut Spans) {
    if let Some(command) = text.strip_prefix('\t') {
        let mut place = state.guest.map_or_else(Place::default, |(_, place)| place);
        let marks = command.len() - command.trim_start_matches(['@', '-', '+']).len();
        guest(
            Language::Bash,
            &mut place,
            &command[marks..],
            1 + marks,
            spans,
        );
        state.guest = (place != Place::default()).then_some((Language::Bash, place));
        return;
    }
    state.guest = None;
    // `target: what it needs`
    let target = text.find(':').filter(|end| {
        let is_assignment = text[*end..].starts_with(":=") || text[..*end].contains('=');
        !is_assignment && !text.starts_with([' ', '#'])
    });
    if let Some(end) = target {
        add(spans, 0..end, Kind::Function);
        let rest = &text[end..];
        let mut found = Vec::new();
        code::line(&syntaxes::MAKE, &MAKE, rest, &mut state.place, &mut found);
        return crate::append(spans, found, end);
    }
    code::line(&syntaxes::MAKE, &MAKE, text, &mut state.place, spans);
}
