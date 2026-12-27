//! Takes PowerShell scripts apart.

use std::collections::HashSet;

use super::{Command, DEEPEST, Parameter, Piece, Reader, Step, Word, walk::MOST};

pub fn parse(script: &str, depth: usize) -> Vec<Step> {
    Parser::new(script, depth).steps(None)
}

/// What a value in front of a pipe stands for.
pub const WRITE: &str = "write-output";

/// The program of `& { ... } arguments`, which runs the block like a function.
pub const CALL: &str = "&";

/// In front of the name of a variable that also counts outside of the current function.
pub const SHARED: &str = "script:";

/// Words in front of a block or a condition.
const AROUND: [&str; 16] = [
    "while", "until", "do", "switch", "try", "finally", "catch", "trap", "begin", "process", "end",
    "return", "throw", "exit", "break", "continue",
];

/// Whether a property of a file is its path.
pub fn is_path(property: &str) -> bool {
    ["fullname", "path", "providerpath", "pspath", "source"].contains(&&*property.to_lowercase())
}

struct Parser<'a> {
    reader: Reader<'a>,
    /// The variables that have a text and not a list. `+=` makes a longer text of the one and adds
    /// something to the other.
    texts: HashSet<String>,
}

/// What an assignment does with the value that a variable had before.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Goes,
    /// The new one comes next to it.
    Stays,
    /// The new one comes behind it, in the same text.
    IsContinued,
}

fn is_name(char: char) -> bool {
    char.is_alphanumeric() || char == '_'
}

fn ends_word(char: char) -> bool {
    char.is_whitespace() || matches!(char, ';' | '|' | '&' | '(' | ')' | '{' | '}' | ',')
}

impl<'a> Parser<'a> {
    fn new(script: &'a str, depth: usize) -> Self {
        let mut reader = Reader::new(script);
        reader.depth = depth;
        Self {
            reader,
            texts: HashSet::new(),
        }
    }

    /// Up to `end`, or to the end of the script.
    fn steps(&mut self, end: Option<char>) -> Vec<Step> {
        let mut steps = Vec::new();
        self.reader.depth += 1;
        if self.reader.depth > DEEPEST {
            self.reader.give_up();
        }
        loop {
            self.skip_lines();
            let Some(next) = self.reader.peek() else {
                break;
            };
            if Some(next) == end {
                self.reader.next();
                break;
            }
            let start = self.reader.at;
            if !matches!(next, ';' | '|' | ')' | '}' | ',') {
                self.statement(&mut steps);
            }
            if self.reader.at == start {
                self.reader.next();
            }
        }
        self.reader.depth -= 1;
        steps
    }

    fn statement(&mut self, steps: &mut Vec<Step>) {
        if ["if", "elseif", "else"]
            .iter()
            .any(|word| self.eat_word(word))
        {
            self.skip_lines();
            // `else if`
            self.eat_word("if");
            self.skip_lines();
            if self.reader.eat("(") {
                let condition = output(self.steps(Some(')')));
                steps.push(Step::Assign(String::new(), vec![condition]));
                self.skip_lines();
            }
            if self.reader.eat("{") {
                steps.push(Step::Maybe(self.steps(Some('}'))));
            }
            return;
        }
        if AROUND.iter().any(|word| self.eat_word(word)) {
            self.skip_spaces();
            // The type of a `catch`.
            while self.reader.starts_with("[") {
                self.eat_brackets();
                self.skip_spaces();
            }
            // The condition. The block after it is a statement of its own.
            if self.reader.eat("(") {
                steps.extend(self.steps(Some(')')));
            }
            return;
        }
        if self.eat_word("foreach") || self.eat_word("for") {
            return self.each(steps);
        }
        if self.eat_word("function") || self.eat_word("filter") {
            self.skip_spaces();
            let name = self
                .reader
                .eat_while(|char| !char.is_whitespace() && !matches!(char, '(' | '{'));
            self.skip_spaces();
            let mut body = Vec::new();
            self.parameters(&mut body);
            self.skip_lines();
            if self.reader.eat("{") {
                body.extend(self.steps(Some('}')));
            }
            steps.push(Step::Function(without_scope(name), body.into()));
            return;
        }
        // `[CmdletBinding()]` may come first.
        let start = self.reader.at;
        for _ in 0..5 {
            if self.reader.starts_with("[") {
                self.eat_brackets();
                self.skip_lines();
            }
        }
        if !self.is_at("param") {
            self.reader.at = start;
        }
        if self.eat_word("param") {
            self.skip_spaces();
            return self.parameters(steps);
        }
        if self.eat_word("class") || self.eat_word("enum") {
            self.reader.eat_while(|char| char != '{');
            self.reader.next();
            self.steps(Some('}'));
            return;
        }
        if self.eat_word("using") {
            self.reader.eat_while(|char| char != '\n');
            return;
        }
        // A block or a group on its own is part of a structure.
        if self.reader.eat("{") {
            return steps.extend(self.steps(Some('}')));
        }
        if let Some(assigned) = self.assignment() {
            self.assign(assigned, steps);
            return;
        }
        let commands = self.pipeline();
        if !commands.is_empty() {
            steps.push(Step::Pipeline(commands));
        }
    }

    /// `foreach ($name in values) { ... }` or `for (...; ...; ...)`.
    fn each(&mut self, steps: &mut Vec<Step>) {
        self.skip_spaces();
        if self.reader.starts_with("-") {
            // `foreach -parallel` or something else that's rare.
            self.reader.eat_while(|char| char != '(' && char != '\n');
        }
        if !self.reader.eat("(") {
            return;
        }
        self.skip_lines();
        let start = self.reader.at;
        if self.reader.eat("$") {
            let name = self.variable_name();
            self.skip_lines();
            if self.eat_word("in") {
                let inner = self.steps(Some(')'));
                let values = match <[Step; 1]>::try_from(inner) {
                    Ok([Step::Pipeline(commands)]) => values_of(commands),
                    Ok(other) => vec![output(other.into())],
                    Err(inner) => vec![output(inner)],
                };
                self.skip_lines();
                let mut body = Vec::new();
                if self.reader.eat("{") {
                    body = self.steps(Some('}'));
                }
                steps.push(Step::For(name, values, body));
                return;
            }
        }
        self.reader.at = start;
        steps.extend(self.steps(Some(')')));
    }

    /// What a function or a script takes.
    fn parameters(&mut self, steps: &mut Vec<Step>) {
        if !self.reader.eat("(") {
            return;
        }
        let mut parameters = Vec::new();
        let mut is_switch = false;
        loop {
            self.skip_lines();
            let start = self.reader.at;
            match self.reader.peek() {
                None => break,
                Some(')') => {
                    self.reader.next();
                    break;
                }
                Some(',') => {
                    self.reader.next();
                    is_switch = false;
                }
                // A type, or something like `[Parameter(Mandatory)]`.
                Some('[') => {
                    self.eat_brackets();
                    let kind = &self.reader.text[start..self.reader.at];
                    is_switch |= kind.eq_ignore_ascii_case("[switch]");
                }
                Some('$') => {
                    self.reader.next();
                    let name = self.variable_name();
                    self.skip_lines();
                    let mut default = None;
                    if self.reader.eat("=") {
                        self.skip_lines();
                        default = Some(self.sum());
                    }
                    parameters.push(Parameter {
                        name,
                        is_switch,
                        default,
                    });
                }
                Some(_) => {
                    self.reader.next();
                }
            }
        }
        steps.push(Step::Parameters(parameters));
    }

    /// If an assignment comes next, skips it up to the value. Returns the names, and what happens
    /// to what the variables had before.
    fn assignment(&mut self) -> Option<(Vec<String>, Before)> {
        let start = self.reader.at;
        let mut names = Vec::new();
        let mut before = Before::Goes;
        loop {
            while self.reader.starts_with("[") {
                self.eat_brackets();
                self.skip_spaces();
            }
            if !self.reader.eat("$") {
                break;
            }
            names.push(self.assigned_name());
            // `$x.y = 1` and `$x[0] = 1` change something in it.
            while self.reader.starts_with(".") || self.reader.starts_with("[") {
                before = Before::Stays;
                if self.reader.starts_with("[") {
                    self.eat_brackets();
                } else {
                    self.reader.next();
                    self.reader.eat_while(is_name);
                }
            }
            self.skip_spaces();
            if self.reader.eat("=") {
                return Some((names, before));
            }
            if self.reader.eat("+=") {
                let is_text = |name: &String| name.starts_with("env:") || self.texts.contains(name);
                if before == Before::Goes && names.iter().all(is_text) {
                    before = Before::IsContinued;
                } else {
                    before = Before::Stays;
                }
                return Some((names, before));
            }
            if ["-=", "*=", "/=", "%=", "??="]
                .iter()
                .any(|sign| self.reader.eat(sign))
            {
                return Some((names, Before::Stays));
            }
            if !self.reader.eat(",") {
                break;
            }
            self.skip_spaces();
        }
        self.reader.at = start;
        None
    }

    fn assign(&mut self, first: (Vec<String>, Before), steps: &mut Vec<Step>) {
        self.skip_lines();
        let mut assigned = vec![first];
        // `$a = $b = 1`
        while let Some(next) = self.assignment() {
            assigned.push(next);
            self.skip_lines();
        }
        let values = self.value(steps);
        let is_text = matches!(&*values, [value] if value.pieces.iter().all(|piece| {
            matches!(piece, Piece::Text(_) | Piece::Variable(_))
        }));
        for (names, before) in assigned.into_iter().rev() {
            // `$a, $b = 1, 2`
            let is_pairwise = names.len() > 1 && names.len() == values.len();
            for (at, name) in names.into_iter().take(MOST).enumerate() {
                let mut values = if is_pairwise {
                    vec![values[at].clone()]
                } else {
                    values.clone()
                };
                let itself = Piece::Variable(name.trim_start_matches(SHARED).into());
                match (before, &mut *values) {
                    (Before::Goes, _) if is_text => {
                        self.texts.insert(name.clone());
                    }
                    (Before::Goes, _) => {
                        self.texts.remove(&name);
                    }
                    (Before::IsContinued, [value]) => value.pieces.insert(0, itself),
                    _ => values.insert(
                        0,
                        Word {
                            pieces: vec![itself],
                            is_quoted: false,
                        },
                    ),
                }
                steps.push(Step::Assign(name, values));
            }
        }
    }

    /// What's after a `=`: the output of a whole structure, of commands, or an expression.
    fn value(&mut self, steps: &mut Vec<Step>) -> Vec<Word> {
        self.skip_lines();
        if self.is_at("if") || self.is_at("foreach") {
            // The variable gets what's written in there.
            let mut inner = Vec::new();
            loop {
                self.statement(&mut inner);
                let end = self.reader.at;
                self.skip_lines();
                if !self.is_at("else") && !self.is_at("elseif") {
                    self.reader.at = end;
                    return vec![output(inner)];
                }
            }
        }
        if ["switch", "for", "while", "do", "try"]
            .iter()
            .any(|word| self.is_at(word))
        {
            self.statement(steps);
            return vec![unknown([])];
        }
        values_of(self.pipeline())
    }

    /// The inside of `@{ name = value; ... }`. The values may be commands.
    fn table(&mut self) -> Word {
        let mut steps = Vec::new();
        let mut entries = Vec::new();
        self.reader.depth += 1;
        if self.reader.depth > DEEPEST {
            self.reader.give_up();
        }
        loop {
            self.skip_lines();
            match self.reader.peek() {
                None => break,
                Some('}') => {
                    self.reader.next();
                    break;
                }
                // The rest of a value such as `try { a } catch { b }`.
                Some('{') => {
                    self.reader.next();
                    steps.extend(self.steps(Some('}')));
                }
                Some(_) if self.is_at("catch") || self.is_at("finally") => {
                    self.statement(&mut steps);
                }
                Some(_) => {
                    let start = self.reader.at;
                    let name = self.operand().as_text().unwrap_or_default().to_owned();
                    self.skip_spaces();
                    if self.reader.eat("=") {
                        entries.push((name, self.value(&mut steps)));
                    }
                    if self.reader.at == start {
                        self.reader.next();
                    }
                }
            }
        }
        self.reader.depth -= 1;
        if !steps.is_empty() {
            entries.push((String::new(), vec![output(steps)]));
        }
        Word {
            pieces: vec![Piece::Table(entries)],
            is_quoted: false,
        }
    }

    fn pipeline(&mut self) -> Vec<Command> {
        let mut commands = Vec::new();
        loop {
            self.skip_spaces();
            let command = self.element();
            if command != Command::default() {
                commands.push(command);
            }
            self.skip_spaces();
            // The next version of PowerShell also takes a pipe on the next line.
            let end = self.reader.at;
            self.skip_lines();
            if self.reader.starts_with("||") || !self.reader.eat("|") {
                self.reader.at = end;
                return commands;
            }
            self.skip_lines();
        }
    }

    /// A command, or an expression.
    fn element(&mut self) -> Command {
        let mut command = Command::default();
        let Some(next) = self.reader.peek() else {
            return command;
        };
        let after = self.reader.rest()[next.len_utf8()..].chars().next();
        let is_call = next == '&' && after != Some('&')
            || next == '.' && after.is_none_or(|after| " \t'\"$({".contains(after));
        if is_call {
            self.reader.next();
            self.skip_spaces();
            if next == '&' && self.reader.starts_with("{") {
                command.words.push(Word::text(CALL));
            }
        } else if matches!(next, '$' | '(' | '@' | '[' | '"' | '\'' | '-' | '!' | '+')
            || next.is_ascii_digit() && self.is_at_number()
        {
            let words = self.expression();
            command.words.push(Word::text(WRITE));
            command.words.extend(words);
        } else if ends_word(next) && next != '{' {
            return command;
        }
        self.arguments(&mut command);
        command
    }

    /// The program and what follows it, up to the end of the command.
    fn arguments(&mut self, command: &mut Command) {
        loop {
            self.skip_spaces();
            let rest = self.reader.rest();
            let Some(next) = self.reader.peek() else {
                return;
            };
            let stream = rest
                .find(|char: char| !(char.is_ascii_digit() || char == '*'))
                .unwrap_or(rest.len());
            if stream <= 1 && rest[stream..].starts_with('>') {
                self.reader.at += stream + 1;
                self.redirection(command);
                continue;
            }
            match next {
                '#' => {
                    self.reader.eat_while(|char| char != '\n');
                }
                ',' => {
                    self.reader.next();
                    self.skip_lines();
                    self.list(&mut command.words);
                }
                '{' => {
                    self.reader.next();
                    command.blocks.push(self.steps(Some('}')));
                }
                '\n' | ';' | '|' | '&' | ')' | '}' => return,
                _ if self.reader.eat("--%") => {
                    let line = self.reader.eat_while(|char| char != '\n' && char != '|');
                    let words = line.split_whitespace();
                    command.words.extend(words.map(Word::text));
                }
                _ => command.words.push(self.argument()),
            }
        }
    }

    /// After a comma. The next argument and the last one are the same, with several values.
    fn list(&mut self, words: &mut Vec<Word>) {
        let next = self.argument();
        if next == Word::default() {
            return;
        }
        match words.pop() {
            None => words.push(next),
            Some(mut last) => {
                if let [Piece::List(values)] = &mut *last.pieces {
                    values.push(next);
                    words.push(last);
                } else {
                    words.push(Word {
                        pieces: vec![Piece::List(vec![last, next])],
                        is_quoted: false,
                    });
                }
            }
        }
    }

    fn redirection(&mut self, command: &mut Command) {
        let appends = self.reader.eat(">");
        if self.reader.eat("&") {
            self.reader.eat_while(|char| char.is_ascii_digit());
            return;
        }
        self.skip_spaces();
        let target = self.argument();
        let list = if appends {
            &mut command.additions
        } else {
            &mut command.outputs
        };
        list.push(target);
    }

    /// One argument of a command. It can be made of several pieces, such as `$a\b"c d"`.
    fn argument(&mut self) -> Word {
        let mut word = Word::default();
        while let Some(next) = self.reader.peek() {
            match next {
                '(' => {
                    self.reader.next();
                    let inner = output(self.steps(Some(')')));
                    word.pieces.extend(self.members(inner).pieces);
                    // After that comes the next argument, even without a space.
                    break;
                }
                next if ends_word(next) => break,
                '"' | '\'' => {
                    word.is_quoted = true;
                    self.string(&mut word);
                }
                '`' => {
                    self.reader.next();
                    word.pieces
                        .extend(self.reader.next().map(escape).map(Piece::Text));
                }
                '$' => {
                    let inner = self.variable();
                    let is_alone = word.pieces.is_empty();
                    let inner = if is_alone { self.members(inner) } else { inner };
                    word.pieces.extend(inner.pieces);
                }
                '@' if word.pieces.is_empty() && !self.is_at_package() => {
                    let term = self.term();
                    word.pieces.extend(term.pieces);
                }
                _ => {
                    self.reader.next();
                    word.push(next);
                }
            }
        }
        word
    }

    /// Values with commas in between.
    fn expression(&mut self) -> Vec<Word> {
        let mut values = vec![self.sum()];
        while self.reader.eat(",") {
            self.skip_lines();
            values.push(self.sum());
        }
        values
    }

    /// Operands with operators in between, and the spaces after them.
    fn sum(&mut self) -> Word {
        let mut current = self.term();
        loop {
            self.skip_spaces();
            let rest = self.reader.rest();
            if self.reader.eat("++") || self.reader.eat("--") {
                // Nothing has to come after it.
            } else if rest.starts_with('+') {
                self.reader.next();
                self.skip_lines();
                let next = self.term();
                current.pieces.extend(next.pieces);
            } else if rest.starts_with(['*', '/', '%', '=', '<', '?', ':'])
                || rest.starts_with('-') && !rest.starts_with("->")
            {
                // Other operators, such as `-join`. What comes out is anyone's guess.
                self.reader.next();
                self.reader
                    .eat_while(|char| char.is_alphanumeric() || "=.?".contains(char));
                self.skip_lines();
                let next = self.term();
                current = either(current, next);
            } else {
                return current;
            }
        }
    }

    /// One operand of an expression.
    fn term(&mut self) -> Word {
        let mut is_changed = false;
        loop {
            self.skip_spaces();
            if self.reader.starts_with("!") || self.reader.starts_with("-") {
                // `-not`
                self.reader.next();
                self.reader.eat_while(char::is_alphabetic);
                is_changed = true;
            } else if self.reader.starts_with("[") {
                let start = self.reader.at;
                self.eat_brackets();
                if self.reader.starts_with("::") {
                    let class = &self.reader.text[start..self.reader.at];
                    return self.members(Word::text(class));
                }
                // Otherwise it's a cast.
            } else {
                break;
            }
        }
        let word = self.operand();
        if is_changed { unknown([word]) } else { word }
    }

    fn operand(&mut self) -> Word {
        let Some(next) = self.reader.peek() else {
            return Word::default();
        };
        match next {
            '(' => {
                self.reader.next();
                let inner = output(self.steps(Some(')')));
                self.members(inner)
            }
            '{' => {
                self.reader.next();
                let inner = output(self.steps(Some('}')));
                unknown([inner])
            }
            '$' => {
                let inner = self.variable();
                self.members(inner)
            }
            '"' | '\'' => {
                let mut word = Word {
                    is_quoted: true,
                    ..Word::default()
                };
                self.string(&mut word);
                self.members(word)
            }
            '@' => self.at_sign(),
            next if ends_word(next) => Word::default(),
            _ => {
                let text = self
                    .reader
                    .eat_while(|char| !ends_word(char) && !"+*/%=".contains(char));
                if text.is_empty() {
                    Word::default()
                } else if is_range(text) {
                    unknown([])
                } else {
                    Word::text(text)
                }
            }
        }
    }

    /// `@(...)`, `@{...}`, `@'...'@`, `@"..."@` or `@name`.
    fn at_sign(&mut self) -> Word {
        let mut word = Word {
            is_quoted: true,
            ..Word::default()
        };
        if self.reader.eat("@(") {
            let inner = output(self.steps(Some(')')));
            return self.members(inner);
        }
        if self.reader.eat("@{") {
            return self.table();
        }
        if self.reader.eat("@'") {
            let text = self.lines_until("\n'@");
            word.pieces.push(Piece::Text(text.into()));
            return self.members(word);
        }
        if self.reader.eat("@\"") {
            let text = self.lines_until("\n\"@");
            Parser::new(text, self.reader.depth).quoted(&mut word, None);
            return self.members(word);
        }
        self.reader.next();
        word.is_quoted = false;
        word.pieces.push(Piece::Variable(self.variable_name()));
        word
    }

    /// The lines between the current one and `end`, which starts with a line break. There may be
    /// none.
    fn lines_until(&mut self, end: &str) -> &'a str {
        self.reader.eat_while(|char| char != '\n');
        let lines = self.reader.eat_until(end);
        lines.strip_prefix('\n').unwrap_or(lines)
    }

    /// Starts at a quote.
    fn string(&mut self, word: &mut Word) {
        if self.reader.eat("\"") {
            self.quoted(word, Some('"'));
            return;
        }
        self.reader.next();
        loop {
            let text = self.reader.eat_until("'");
            word.pieces.push(Piece::Text(text.into()));
            // Two of them stand for one.
            if !self.reader.eat("'") {
                return;
            }
            word.push('\'');
        }
    }

    /// Text in double quotes.
    fn quoted(&mut self, word: &mut Word, end: Option<char>) {
        while let Some(next) = self.reader.peek() {
            if next == '$' {
                let inner = self.variable();
                word.pieces.extend(inner.pieces);
                continue;
            }
            self.reader.next();
            if Some(next) == end {
                if self.reader.eat("\"") {
                    word.push('"');
                    continue;
                }
                return;
            }
            if next == '`' {
                word.pieces
                    .extend(self.reader.next().map(escape).map(Piece::Text));
            } else {
                word.push(next);
            }
        }
    }

    /// Starts at `$`.
    fn variable(&mut self) -> Word {
        self.reader.next();
        let piece = if self.reader.eat("(") {
            return output(self.steps(Some(')')));
        } else if self.reader.eat("{") {
            Piece::Variable(without_scope(self.reader.eat_until("}")))
        } else if self
            .reader
            .peek()
            .is_some_and(|next| is_name(next) || next == ':')
        {
            Piece::Variable(self.variable_name())
        } else if self.reader.eat("?") || self.reader.eat("$") || self.reader.eat("^") {
            Piece::Unknown(Vec::new())
        } else {
            Piece::Text("$".into())
        };
        Word {
            pieces: vec![piece],
            is_quoted: false,
        }
    }

    /// Like the others, but the scope of the script stays in front of it.
    fn assigned_name(&mut self) -> String {
        let start = self.reader.at;
        let name = self.variable_name();
        let given = self.reader.text[start..self.reader.at].to_lowercase();
        if given.starts_with("script:") || given.starts_with("global:") {
            format!("{SHARED}{name}")
        } else {
            name
        }
    }

    fn variable_name(&mut self) -> String {
        let start = self.reader.at;
        self.reader.eat_while(is_name);
        // `$env:x`, but not the colon in `"$x: text"`.
        let rest = self.reader.rest();
        if rest.starts_with(':') && rest[1..].starts_with(is_name) {
            self.reader.next();
            self.reader.eat_while(is_name);
        }
        without_scope(&self.reader.text[start..self.reader.at])
    }

    /// What comes after a value: `.Name`, `.Method(...)`, `::Method(...)` and `[0]`.
    fn members(&mut self, mut word: Word) -> Word {
        let mut calls = 0;
        loop {
            let rest = self.reader.rest();
            if rest.starts_with('[') {
                // One of the values.
                self.eat_brackets();
                continue;
            }
            let is_static = rest.starts_with("::");
            let sign = if is_static { 2 } else { 1 };
            if rest.starts_with(".'") || rest.starts_with(".\"") || rest.starts_with(".$") {
                // `$x.'a name'` and `$x.$name`
                self.reader.next();
                let mut name = Word::default();
                if self.reader.starts_with("$") {
                    name = self.variable();
                } else {
                    self.string(&mut name);
                }
                word = either(word, name);
                continue;
            }
            if !is_static && !rest.starts_with('.') || !rest[sign..].starts_with(is_name) {
                return word;
            }
            self.reader.at += sign;
            let name = self.reader.eat_while(is_name);
            if self.reader.eat("(") {
                calls += 1;
                self.reader.depth += 1;
                if calls > DEEPEST || self.reader.depth > DEEPEST {
                    self.reader.give_up();
                }
                let mut words = Vec::new();
                loop {
                    self.skip_lines();
                    match self.reader.peek() {
                        None => break,
                        Some(')') => {
                            self.reader.next();
                            break;
                        }
                        Some(',') => {
                            self.reader.next();
                        }
                        Some(_) => {
                            let start = self.reader.at;
                            words.extend(self.expression());
                            if self.reader.at == start {
                                self.reader.next();
                            }
                        }
                    }
                }
                self.reader.depth -= 1;
                // It's like a command, with the object as its first argument.
                let mut command = Command::default();
                if is_static {
                    let class = word.as_text().unwrap_or_default();
                    command.words.push(Word::text(format!("{class}::{name}")));
                } else {
                    command.words.push(Word::text(format!(".{name}")));
                    command.words.push(word);
                }
                command.words.extend(words);
                word = output(vec![Step::Pipeline(vec![command])]);
            } else if is_static {
                word = unknown([]);
            } else if !is_path(name) {
                word = match &*word.pieces {
                    [Piece::Variable(of)] => Word {
                        pieces: vec![Piece::Member(of.clone(), name.to_lowercase())],
                        is_quoted: false,
                    },
                    _ => either(word, Word::default()),
                };
            }
        }
    }

    /// `[...]` with everything in it.
    fn eat_brackets(&mut self) {
        let mut depth = 0;
        while let Some(next) = self.reader.next() {
            match next {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return;
            }
        }
    }

    /// `@name` stands for a variable, but `@scope/name` for itself.
    fn is_at_package(&self) -> bool {
        let rest = self.reader.rest()[1..].trim_start_matches(is_name);
        rest.len() < self.reader.rest().len() - 1
            && !rest.is_empty()
            && !rest.starts_with(ends_word)
    }

    /// `7` and `1.5` are numbers, but `7z` is a program.
    fn is_at_number(&self) -> bool {
        let rest = self.reader.rest();
        let end = rest.find(|char| ends_word(char) || "+-*/%=<>".contains(char));
        let word = rest[..end.unwrap_or(rest.len())].to_lowercase();
        // `64MB` and `5L`
        let number = word.trim_end_matches(['b', 'd', 'l']);
        let number = number.trim_end_matches(['k', 'm', 'g', 't', 'p']);
        number.parse::<f64>().is_ok() || is_range(&word)
    }

    fn skip_spaces(&mut self) {
        loop {
            self.reader
                .eat_while(|char| char.is_whitespace() && char != '\n');
            if self.reader.eat("<#") {
                self.reader.eat_until("#>");
            } else if !self.reader.eat("`\n") && !self.reader.eat("`\r\n") {
                return;
            }
        }
    }

    /// Skips empty lines and comments, too.
    fn skip_lines(&mut self) {
        loop {
            self.skip_spaces();
            if self.reader.peek() == Some('#') {
                self.reader.eat_while(|char| char != '\n');
            } else if !self.reader.eat("\n") {
                return;
            }
        }
    }

    fn is_at(&self, word: &str) -> bool {
        let rest = self.reader.rest();
        rest.get(..word.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(word))
            && rest[word.len()..].chars().next().is_none_or(ends_word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let is_next = self.is_at(word);
        if is_next {
            self.reader.at += word.len();
        }
        is_next
    }
}

fn unknown<const N: usize>(from: [Word; N]) -> Word {
    Word {
        pieces: vec![Piece::Unknown(from.into())],
        is_quoted: true,
    }
}

/// `1..5`
fn is_range(text: &str) -> bool {
    text.split_once("..").is_some_and(|(start, end)| {
        let mut digits = start.chars().chain(end.chars());
        digits.all(|char| char.is_ascii_digit() || char == '-')
    })
}

/// Made from both of them. However long an expression is, this stays flat.
fn either(first: Word, second: Word) -> Word {
    let mut from = Vec::new();
    for word in [first, second] {
        let mut known = Word {
            pieces: Vec::new(),
            is_quoted: true,
        };
        for piece in word.pieces {
            match piece {
                Piece::Unknown(inner) => from.extend(inner),
                piece => known.pieces.push(piece),
            }
        }
        if !known.pieces.is_empty() {
            from.push(known);
        }
    }
    Word {
        pieces: vec![Piece::Unknown(from)],
        is_quoted: true,
    }
}

fn output(steps: Vec<Step>) -> Word {
    Word {
        pieces: vec![Piece::Output(steps)],
        is_quoted: false,
    }
}

/// The values of a pipeline that's only an expression, or else what it writes.
fn values_of(mut commands: Vec<Command>) -> Vec<Word> {
    if let [command] = &mut *commands
        && command.words.first().and_then(Word::as_text) == Some(WRITE)
        && command.blocks.is_empty()
    {
        return command.words.drain(1..).collect();
    }
    vec![output(vec![Step::Pipeline(commands)])]
}

/// Names don't distinguish between upper and lower case, and where a variable lives mostly doesn't
/// matter here. Only those of the environment are different ones, and `$using:x`.
fn without_scope(name: &str) -> String {
    let name = name.to_lowercase();
    match name.split_once(':') {
        Some(("script" | "global" | "local" | "private", name)) => name.into(),
        _ => name,
    }
}

fn escape(char: char) -> String {
    match char {
        'n' => "\n".into(),
        't' => "\t".into(),
        'r' | '0' => String::new(),
        _ => char.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{super::show, *};

    #[track_caller]
    fn check(script: &str, expected: &str) {
        assert_eq!(show(&parse(script, 0)), expected, "{script}");
    }

    #[test]
    fn commands_are_told_apart() {
        check("a b -c d", "a b -c d");
        check("a; b && c || d\ne | f |\n g", "a\nb\nc\nd\ne | f | g");
        check("a `\n  b # c; d\ne <# f\n g #> h", "a b\ne h");
        check(
            "& 'a b' c; . $x d; & { e } f; . { g }",
            "a b c\n$x d\n& f {e}\n{g}",
        );
        check(
            ".\\x.ps1 -A:b; ..\\y; 7z a b",
            ".\\x.ps1 -A:b\n..\\y\n7z a b",
        );
        check("a 2>&1 > b >> c 2> d *> e", "a > b > d > e >> c");
        check("", "");
        check(")};|&", "");
    }

    #[test]
    fn quotes_keep_things_together() {
        check(
            r#"git commit -m "a; rm b" 'c ''d'' $e'"#,
            "git commit -m a; rm b c 'd' $e",
        );
        check(
            "a \"x `\"y`\" \"\"z\"\" `$b $c d\"",
            "a x \"y\" \"z\" $b $c d",
        );
        check("a @'\nb \"c\"; d $e\n'@ f", "a b \"c\"; d $e f");
        check("a @\"\nb \"c\"; d $e\n\"@ f", "a b \"c\"; d $e f");
        check("a --% b \"c; d", "a b \"c; d");
        check("a @'\n'@ b; c @\"\n\"@; d", "a '' b\nc ''\nd");
        check("echo a`;b", "echo a;b");
        check("64MB * 2 | a; 7zip b", "write-output ?{64MB 2} | a\n7zip b");
    }

    #[test]
    fn values_are_followed() {
        check(
            "$a = 'x'; $env:B = \"$a\\y\"; $script:c = $a",
            "a = x\nenv:b = $a\\y\nscript:c = $a",
        );
        check(
            "$a = 'x', \"y\"; $b = @('x'; 'y')",
            "a = x y\nb = $(write-output x; write-output y)",
        );
        check(
            "$a = git status | b; [string]$c = 1",
            "a = $(git status | b)\nc = 1",
        );
        check(
            "$a, $b = 1; $c = $d = 2; $x += 3",
            "a = 1\nb = 1\nd = 2\nc = 2\nx = $x 3",
        );
        check("$a, $b = 1, $c", "a = 1\nb = $c");
        check(
            "$global:a = 'x'; $script:a += 'y'; $using:b",
            "script:a = x\nscript:a = $ay\nwrite-output $using:b",
        );
        check(
            "$a = 'x'; $a += 'y'; $env:A += \"z\"; $a = @('x'); $a += 'y'",
            "a = x\na = $ay\nenv:a = $env:az\na = $(write-output x)\na = $a y",
        );
        check(
            "$a.b = 1; $a[0] = 2; $a.b.c()",
            "a = $a 1\na = $a 2\nwrite-output $(.c $a.b)",
        );
        check("'a', $b | rm", "write-output a $b | rm");
        check("$a + '\\b' | c", "write-output $a\\b | c");
        check("$a -join ',' | c", "write-output ?{$a ,} | c");
        check(
            "1..3 | c; -not $a",
            "write-output ? | c\nwrite-output ?{$a}",
        );
        check("1 + $a - $b + $c * 2", "write-output ?{1$a $b $c 2}");
    }

    #[test]
    fn arguments_can_be_expressions() {
        check(
            "rm $a, 'b' (join-path $c d) @e",
            "rm ($a b) $(join-path $c d) $e",
        );
        check("npx @a/b@c @d; e@f", "npx @a/b@c $d\ne@f");
        check(
            "rm $env:TEMP\\x \"$env:TEMP\\$($a.b)\" ${c d}\\e",
            "rm $env:temp\\x $env:temp\\$(write-output $a.b) $c d\\e",
        );
        check(
            "rm $_.FullName $a[0].Name (gci x).Path",
            "rm $_ $a.name $(gci x)",
        );
        check("a -b:$false \"$x: y\"", "a -b:$false $x: y");
        check(
            "$a.'b c' | d; $a.$b.c | e",
            "write-output ?{$a b c} | d\nwrite-output ?{$a $b} | e",
        );
        check(
            "[x]@{ a = b c; 'd' = 1\n e={ f }; g = if ($h) { i } else { j } } | k",
            "write-output @{a=$(b c); d=1; e=$({f}); \
             g=$( = $(write-output $h); maybe {i}; maybe {j})} | k",
        );
        check("$a = @{ b = 1 }; c @a", "a = @{b=1}\nc $a");
        check("a (b", "a $(b)");
        check("a b, 'c',\n $d e, {f}", "a (b c $d) e {f}");
    }

    #[test]
    fn methods_are_like_commands() {
        check(
            "[IO.File]::Delete(\"$a\\b\"); (Get-Item x).Delete()",
            "write-output $([IO.File]::Delete $a\\b)\nwrite-output $(.Delete $(Get-Item x))",
        );
        check(
            "$x = [IO.Path]::Combine($a, 'b')",
            "x = $([IO.Path]::Combine $a b)",
        );
        check("[void](rm x)", "write-output $(rm x)");
    }

    #[test]
    fn structures_are_transparent() {
        check(
            "if (a) { b } elseif (c)\n{ d } else { e }; f",
            " = $(a)\nmaybe {b}\n = $(c)\nmaybe {d}\nmaybe {e}\nf",
        );
        check(
            "$a = if (b) { 'c' }\nelse if (d) { e } else { f }\ng",
            "a = $( = $(b); maybe {write-output c};  = $(d); maybe {e}; maybe {f})\ng",
        );
        check(
            "$a = foreach ($b in c) { d }; $e = try { f } catch { g }; h",
            "a = $(for b = $(c) {d})\ne = ?\nf\ng\nh",
        );
        check(
            "foreach ($x in 'a', $b) { rm $x }; c",
            "for x = a $b {rm $x}\nc",
        );
        check(
            "foreach ($x in gci y)\n{ rm $x }",
            "for x = $(gci y) {rm $x}",
        );
        check(
            "for ($i = 0; $i -lt 3; $i++) { a }",
            "i = 0\nwrite-output ?{$i 3}\nwrite-output $i\na",
        );
        check("try { a } catch [X] { b } finally { c }", "a\nb\nc");
        check(
            "function f([string]$p = $x, $q) { rm $p }; f x",
            "f() {param p=$x q; rm $p}\nf x",
        );
        check(
            "function f { param([Switch] $A, # one\n $B = 1 + $c, [x[]]$D) }",
            "f() {param a! b=1$c d}",
        );
        check(
            "filter global:F { [CmdletBinding()] param([Parameter(Mandatory)] [x]$P)\n a }",
            "f() {param p; a}",
        );
        check(
            "switch ($a) { 'x' { b } default { c } }",
            "write-output $a\nwrite-output x default {b} {c}",
        );
        check("gci | % { rm $_ } | ? Name", "gci | % {rm $_} | ? Name");
        check("return a; exit 1", "a\nwrite-output 1");
        check("$i++\na\n$i--; b", "write-output $i\na\nwrite-output $i\nb");
    }
}
