//! Takes PowerShell scripts apart.

use std::{
    collections::{HashMap, HashSet},
    mem,
};

use super::{
    Command, DEEPEST, Open, Parameter, Piece, Reader, Step, Word, close, programs::split,
    walk::MOST,
};

pub fn parse(script: &str, depth: usize) -> Vec<Step> {
    let mut parser = Parser::new(script, depth);
    let mut steps = parser.steps(None);
    parser.reader.admit(&mut steps);
    steps
}

/// What a value in front of a pipe stands for.
pub const WRITE: &str = "write-output";

/// The program of `& { ... } arguments`, which runs the block like a function.
pub const CALL: &str = "&";

/// Instead of the name of an entry in a table, this stands for any of them.
pub const ANY: &str = "*";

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
    /// Where each `[` ends, for those that have an end. Only filled once it's needed.
    brackets: Option<HashMap<usize, usize>>,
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

/// Typographic quotes and dashes get into commands that were copied from a document, so PowerShell
/// takes them for plain ones.
fn plain(char: char) -> char {
    match char {
        '\u{2018}'..='\u{201b}' => '\'',
        '\u{201c}'..='\u{201e}' => '"',
        '\u{2013}'..='\u{2015}' => '-',
        _ => char,
    }
}

/// Nothing else does, whatever Unicode calls it. The rest of the white space is like a space.
fn ends_line(char: char) -> bool {
    matches!(char, '\r' | '\n')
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
            brackets: None,
        }
    }

    /// Up to `end`, or to the end of the script.
    fn steps(&mut self, end: Option<char>) -> Vec<Step> {
        let mut steps = Vec::new();
        // What only runs if there was a folder, or if something else has failed: `cd a && b || c`
        let mut open: Vec<Open> = Vec::new();
        let mut is_next = false;
        let mut was_fallback = false;
        // Whether something in front of the last one can fail.
        let mut is_unsure = false;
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
            let is_fallback = self.reader.eat("||");
            if is_fallback || self.reader.eat("&&") {
                is_next = true;
                let goes = steps.last().is_some_and(Step::goes);
                let is_after_going = is_fallback && is_unsure && goes;
                is_unsure |= !goes;
                if is_after_going {
                    // Behind `a && cd b ||`, the shell is where it was before.
                    steps.insert(steps.len() - 1, Step::Maybe(Vec::new()));
                }
                if is_fallback || was_fallback {
                    close(&mut open, &mut steps);
                }
                if is_after_going {
                    open.push((steps.len(), Step::Else));
                } else if is_fallback {
                    open.push((steps.len(), Step::Maybe));
                } else if steps.last().is_some_and(Step::goes) {
                    open.push((steps.len(), Step::Went));
                }
                was_fallback = is_fallback;
            } else if !matches!(next, ';' | '|' | ')' | '}' | ',') {
                if !is_next {
                    close(&mut open, &mut steps);
                    was_fallback = false;
                    is_unsure = false;
                }
                is_next = false;
                self.statement(&mut steps);
            }
            if self.reader.at == start {
                self.reader.next();
            }
        }
        close(&mut open, &mut steps);
        self.reader.depth -= 1;
        steps
    }

    fn statement(&mut self, steps: &mut Vec<Step>) {
        // `:name while (...) { ... }`
        if self.reader.eat(":") {
            self.reader.eat_while(is_name);
            self.skip_lines();
        }
        let is_else = self.is_at("elseif") || self.is_at("else");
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
                let branch = self.steps(Some('}'));
                steps.push(match is_else {
                    true => Step::Else(branch),
                    false => Step::Maybe(branch),
                });
            }
            return;
        }
        if self.eat_word("switch") {
            return self.switch(steps);
        }
        let may_not_run = ["try", "catch", "while"]
            .iter()
            .any(|word| self.is_at(word));
        let is_try = self.is_at("try");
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
            self.skip_lines();
            if may_not_run && self.reader.eat("{") {
                let mut inside = self.steps(Some('}'));
                if is_try && !inside.is_empty() {
                    // Only the rest doesn't run after something has failed.
                    steps.push(inside.remove(0));
                }
                if !inside.is_empty() {
                    steps.push(Step::Maybe(inside));
                }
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
        let ends_statement = |char| ends_line(char) || matches!(char, ';' | '&' | '|');
        if self.eat_word("class") || self.eat_word("enum") {
            self.reader
                .eat_while(|char| !ends_statement(char) && char != '{');
            self.skip_lines();
            if self.reader.eat("{") {
                // Nobody knows which methods run. A function that isn't called is looked at in the end.
                let body = self.steps(Some('}'));
                steps.push(Step::Function(String::new(), body.into()));
            }
            return;
        }
        if self.eat_word("using") {
            self.reader.eat_while(|char| !ends_statement(char));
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
        if commands.is_empty() {
            return;
        }
        let step = Step::Pipeline(commands);
        let is_job = self.reader.starts_with("&") && !self.reader.starts_with("&&");
        // `cd a &` runs in a process of its own.
        steps.push(match is_job && self.reader.eat("&") {
            true => Step::Scope(vec![step]),
            false => step,
        });
    }

    /// `switch -Regex (value) { a { ... } default { ... } }`, after the first word.
    fn switch(&mut self, steps: &mut Vec<Step>) {
        self.skip_spaces();
        self.reader
            .eat_while(|char| !matches!(char, '(' | '{') && !ends_line(char));
        if self.reader.eat("(") {
            let value = output(self.steps(Some(')')));
            steps.push(Step::Assign(String::new(), vec![value]));
        }
        self.skip_lines();
        if !self.reader.eat("{") {
            return;
        }
        let mut is_first = true;
        loop {
            self.skip_lines();
            let start = self.reader.at;
            match self.reader.peek() {
                None => return,
                Some('}') => {
                    self.reader.next();
                    return;
                }
                Some('{') => {
                    self.reader.next();
                    let branch = self.steps(Some('}'));
                    steps.push(match mem::take(&mut is_first) {
                        true => Step::Maybe(branch),
                        false => Step::Else(branch),
                    });
                }
                // What it's compared with.
                Some(_) => drop(self.operand()),
            }
            if self.reader.at == start {
                self.reader.next();
            }
        }
    }

    /// `foreach ($name in values) { ... }` or `for (...; ...; ...)`.
    fn each(&mut self, steps: &mut Vec<Step>) {
        self.skip_spaces();
        if self.peek() == Some('-') {
            // `foreach -parallel` or something else that's rare.
            self.reader
                .eat_while(|char| char != '(' && !ends_line(char));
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
        let inner = self.steps(Some(')'));
        let first = match inner.first() {
            Some(Step::Assign(name, values)) => Some((name.clone(), values.clone())),
            _ => None,
        };
        steps.extend(inner);
        self.skip_lines();
        // `for ($i = 1; $i -le 3; $i++)`: only running it tells what comes after the first one.
        if let Some((name, mut values)) = first.filter(|_| self.reader.eat("{")) {
            values.push(unknown([]));
            let body = self.steps(Some('}'));
            steps.push(Step::For(name, values, body));
        }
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
            let has_sign =
                self.eat('-') || ["*", "/", "%", "??"].iter().any(|it| self.reader.eat(it));
            if has_sign && self.reader.eat("=") {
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
        // Only one variable gets the value itself, and the others get it from that one. Within each
        // other, copies would grow without end.
        let mut left = Vec::from([values]);
        for (names, before) in assigned.into_iter().rev() {
            // `$a, $b = 1, 2`
            if let [all] = &mut *left
                && all.len() == names.len()
            {
                left = all.drain(..).map(|value| vec![value]).collect();
            }
            let mut set = Vec::new();
            for (at, name) in names.into_iter().take(MOST).enumerate() {
                let itself = Piece::Variable(name.trim_start_matches(SHARED).into());
                let get = |piece: &Piece| {
                    vec![Word {
                        pieces: vec![piece.clone()],
                        is_quoted: false,
                    }]
                };
                let mut values = match left.get_mut(at) {
                    Some(values) => {
                        set.push(get(&itself));
                        mem::take(values)
                    }
                    None => set.first().cloned().unwrap_or_default(),
                };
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
            // Together again, for the variables in front of these.
            left = vec![set.concat()];
        }
    }

    /// What's after a `=`: the output of a whole structure, of commands, or an expression.
    fn value(&mut self, steps: &mut Vec<Step>) -> Vec<Word> {
        self.skip_lines();
        let has_output = ["if", "foreach", "switch", "try"];
        if has_output.iter().any(|word| self.is_at(word)) {
            // The variable gets what's written in there.
            let mut inner = Vec::new();
            loop {
                self.statement(&mut inner);
                let end = self.reader.at;
                self.skip_lines();
                if self.reader.starts_with("{") {
                    // The block after `try`.
                    continue;
                }
                let goes_on = ["else", "elseif", "catch", "finally"];
                if !goes_on.iter().any(|word| self.is_at(word)) {
                    self.reader.at = end;
                    return vec![output(inner)];
                }
            }
        }
        if self.is_at("for") || AROUND.iter().any(|word| self.is_at(word)) {
            self.statement(steps);
            return vec![unknown([])];
        }
        let commands = self.pipeline();
        while self.reader.eat("&&") || self.reader.eat("||") {
            self.skip_lines();
            steps.push(Step::Pipeline(self.pipeline()));
        }
        values_of(commands)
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
        let Some(next) = self.peek() else {
            return command;
        };
        let after = self.reader.rest().chars().map(plain).nth(1);
        let is_type = next == '[' && !after.is_some_and(ends_line);
        if next == '&' && after != Some('&') || self.is_at_dot() {
            self.reader.next();
            self.skip_spaces();
            if next == '&' && self.reader.starts_with("{") {
                command.words.push(Word::text(CALL));
            } else if self.is_at_dot() {
                // The `&` was for what came before: `a &. b`
                self.reader.next();
            }
        } else if matches!(next, '$' | '(' | '@' | '"' | '\'' | '-' | '!' | '+')
            || is_type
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

    /// Whether a `.` comes next that runs a script or a block: `. $x`.
    fn is_at_dot(&self) -> bool {
        let is_program = |after: char| after.is_whitespace() || "'\"$({".contains(plain(after));
        let after = self.reader.rest().strip_prefix('.');
        after.is_some_and(|after| after.chars().next().is_none_or(is_program))
    }

    /// The program and what follows it, up to the end of the command.
    fn arguments(&mut self, command: &mut Command) {
        let mut is_after_block = false;
        loop {
            self.skip_spaces();
            let rest = self.reader.rest();
            let Some(next) = self.reader.peek() else {
                return;
            };
            // `2>` and `*>`
            let after = rest.strip_prefix(|char| matches!(char, '1'..='6' | '*'));
            if after.unwrap_or(rest).starts_with('>') {
                self.reader.eat_while(|char| char != '>');
                self.reader.next();
                self.redirection(command);
                continue;
            }
            match next {
                '#' => {
                    self.reader.eat_while(|char| !ends_line(char));
                }
                ',' => {
                    self.reader.next();
                    self.skip_lines();
                    if !is_after_block {
                        self.list(&mut command.words);
                    }
                }
                '{' => {
                    self.reader.next();
                    command.blocks.push(self.steps(Some('}')));
                    is_after_block = true;
                    continue;
                }
                '\r' | '\n' | ';' | '|' | '&' | ')' | '}' => return,
                _ if self.eat_word("--%") => {
                    let words = split(self.verbatim());
                    command.words.extend(words.into_iter().map(Word::text));
                }
                _ => command.words.push(self.argument()),
            }
            is_after_block = false;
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
            // `2>&1`
            self.reader.next();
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

    /// What comes after `--%`. The program gets the rest of the line as it is.
    fn verbatim(&mut self) -> &'a str {
        let rest = self.reader.rest();
        let mut in_quotes = false;
        let end = rest.char_indices().find(|(at, char)| {
            in_quotes ^= plain(*char) == '"';
            ends_line(*char) || !in_quotes && (*char == '|' || rest[*at..].starts_with("&&"))
        });
        let line = &rest[..end.map_or(rest.len(), |(at, _)| at)];
        self.reader.at += line.len();
        line
    }

    /// One argument of a command, or the name of a parameter with its value: `-Path:a`.
    fn argument(&mut self) -> Word {
        let rest = self.reader.rest();
        let mut start = rest.chars();
        let is_name = start.next().map(plain) == Some('-')
            && start
                .next()
                .is_some_and(|char| char.is_alphabetic() || "_?".contains(char));
        if !is_name {
            return self.value_of_argument(Word::default());
        }
        self.reader.next();
        // Not even a backtick or a `$` means anything in here.
        let ends_name = |char| ends_word(char) || ".[:'\"".contains(plain(char));
        let name = self.reader.eat_while(|char| !ends_name(char));
        let mut word = Word {
            pieces: vec![Piece::Text(format!("-{name}"))],
            is_quoted: false,
        };
        match self.peek() {
            Some(':') => {
                self.reader.next();
                word.push(':');
                self.skip_spaces();
                let value = self.value_of_argument(Word::default());
                word.pieces.extend(value.pieces);
                word
            }
            // Then it isn't a name after all.
            Some('\'' | '"') => self.value_of_argument(word),
            _ => word,
        }
    }

    /// The rest of an argument. It can be made of several pieces, such as `$a\b"c d"`.
    fn value_of_argument(&mut self, mut word: Word) -> Word {
        if word.pieces.is_empty() {
            // These end where they end. If something follows without a space, it's the next one.
            match self.peek() {
                Some('(' | '\'' | '"') => return self.operand(),
                Some('@') if !self.is_at_package() => return self.operand(),
                Some(']') => {
                    self.reader.next();
                    return Word::text("]");
                }
                Some('$') => {
                    let is_output = self.reader.starts_with("$(");
                    let value = self.variable();
                    let rest = self.reader.rest();
                    let is_all = rest.starts_with(ends_word)
                        || rest.starts_with(['.', '[', '='])
                        || rest.starts_with("::");
                    if is_output || is_all || rest.is_empty() {
                        return self.members(value);
                    }
                    word = value;
                }
                _ => {}
            }
        }
        while let Some(next) = self.reader.peek() {
            match plain(next) {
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
                '$' => word.pieces.extend(self.variable().pieces),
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
            let mut start = rest.chars().map(plain);
            let start = (start.next(), start.next());
            if let (Some('+'), Some('+')) | (Some('-'), Some('-')) = start {
                // Nothing has to come after it.
                self.reader.next();
                self.reader.next();
            } else if rest.starts_with('+') {
                self.reader.next();
                self.skip_lines();
                let next = self.term();
                current.pieces.extend(next.pieces);
            } else if rest.starts_with(['*', '/', '%', '=', '<', '?', ':'])
                || start.0 == Some('-') && start.1 != Some('>')
            {
                if self.eat('-') {
                    let operator = self.reader.eat_while(char::is_alphanumeric);
                    if operator.eq_ignore_ascii_case("f") {
                        current = self.formatted(current);
                        continue;
                    }
                }
                // Other operators, such as `-join`. What comes out is anyone's guess.
                let sign = self.reader.eat_while(|char| "*/%=<?:.".contains(char));
                if sign.ends_with('=') {
                    // `[a]::b = c` runs a command.
                    self.reader.depth += 1;
                    if self.reader.depth > DEEPEST {
                        self.reader.give_up();
                    }
                    let mut steps = Vec::new();
                    for value in self.value(&mut steps) {
                        current = either(current, value);
                    }
                    if !steps.is_empty() {
                        current = either(current, output(steps));
                    }
                    self.reader.depth -= 1;
                    continue;
                }
                self.skip_lines();
                let next = self.term();
                current = either(current, next);
            } else {
                return current;
            }
        }
    }

    /// `'{0}\{1}' -f $a, $b`, after the operator.
    fn formatted(&mut self, format: Word) -> Word {
        let mut values = Vec::new();
        loop {
            self.skip_lines();
            values.push(Some(self.term()));
            self.skip_spaces();
            if !self.reader.eat(",") {
                break;
            }
        }
        let mut word = Word {
            pieces: Vec::new(),
            is_quoted: true,
        };
        for piece in format.pieces {
            let Piece::Text(text) = &piece else {
                word.pieces.push(piece);
                continue;
            };
            let mut rest = &**text;
            while let Some((before, after)) = rest.split_once('{') {
                word.pieces.push(Piece::Text(before.into()));
                let (place, after) = after.split_once('}').unwrap_or((after, ""));
                let number = place.split([',', ':']).next().unwrap_or_default();
                let number = number.trim().parse::<usize>().ok();
                // Only once, because copies within each other would grow without end.
                let value = number.and_then(|number| values.get_mut(number)?.take());
                let value = value.unwrap_or_else(|| unknown([]));
                word.pieces.extend(value.pieces);
                rest = after;
            }
            word.pieces.push(Piece::Text(rest.into()));
        }
        word
    }

    /// One operand of an expression.
    fn term(&mut self) -> Word {
        let mut is_changed = false;
        loop {
            self.skip_spaces();
            if let Some('!' | '-') = self.peek() {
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
        let Some(next) = self.peek() else {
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
                if inner.as_text().is_some() {
                    // It isn't a variable, but a strange name such as `$#`.
                    return self.value_of_argument(inner);
                }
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
                    .eat_while(|char| !ends_word(char) && !"+*/%=<>#'\"".contains(plain(char)));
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
        self.reader.next();
        if let Some(quote @ ('\'' | '"')) = self.peek() {
            let text = self.lines_until(quote);
            if quote == '"' {
                let mut inner = Parser::new(text, self.reader.depth);
                inner.quoted(&mut word, None);
                self.reader.problem = self.reader.problem.or(inner.reader.problem);
            } else {
                word.pieces.push(Piece::Text(text.into()));
            }
            return self.members(word);
        }
        word.is_quoted = false;
        word.pieces.push(Piece::Variable(self.variable_name()));
        word
    }

    /// The lines between the current one and the one that starts with `quote` and `@`. There may be
    /// none.
    fn lines_until(&mut self, quote: char) -> &'a str {
        self.reader.eat_while(|char| !ends_line(char));
        let rest = self.reader.rest();
        let is_end = |at: &usize| {
            let mut start = rest[at + 1..].chars();
            start.next().map(plain) == Some(quote) && start.next() == Some('@')
        };
        let mut line_ends = rest.match_indices(ends_line).map(|(at, _)| at);
        let end = line_ends.find(is_end);
        self.reader.at += end.map_or(rest.len(), |at| at + 1);
        // The quote and the `@`.
        self.reader.next();
        self.reader.next();
        let lines = &rest[..end.unwrap_or(rest.len())];
        let lines = lines.strip_suffix('\r').unwrap_or(lines);
        let lines = lines.strip_prefix('\r').unwrap_or(lines);
        lines.strip_prefix('\n').unwrap_or(lines)
    }

    /// Starts at a quote.
    fn string(&mut self, word: &mut Word) {
        if self.eat('"') {
            self.quoted(word, Some('"'));
            return;
        }
        self.reader.next();
        loop {
            let text = self.reader.eat_while(|char| plain(char) != '\'');
            word.pieces.push(Piece::Text(text.into()));
            self.reader.next();
            // Two of them stand for one.
            if !self.eat('\'') {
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
            if Some(plain(next)) == end {
                if self.eat('"') {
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
                let start = self.reader.at + 1;
                self.eat_brackets();
                let key = self.reader.text.get(start..self.reader.at - 1);
                let key = key.unwrap_or_default().trim();
                let name = key.trim_matches(['\'', '"']);
                let is_number = name.starts_with(|char: char| char.is_ascii_digit() || char == '-');
                if let [Piece::Variable(of)] = &*word.pieces
                    && !is_number
                    && !key.is_empty()
                {
                    let is_name = name.len() < key.len() && !name.contains('$');
                    let name = if is_name {
                        name.to_lowercase()
                    } else {
                        ANY.into()
                    };
                    word.pieces = vec![Piece::Member(of.clone(), name)];
                }
                continue;
            }
            let is_static = rest.starts_with("::");
            let sign = if is_static { 2 } else { 1 };
            let mut start = rest.chars().map(plain);
            if start.next() == Some('.') && matches!(start.next(), Some('\'' | '"' | '$')) {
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
                let mut command = Command::default();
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
                        // `$x.ForEach({ ... })`
                        Some('{') => {
                            self.reader.next();
                            command.blocks.push(self.steps(Some('}')));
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
                if is_static {
                    let class = word.as_text().unwrap_or_default();
                    command.words.push(Word::text(format!("{class}::{name}")));
                } else {
                    command.words.push(Word::text(format!(".{name}")));
                }
                if !is_static || word.as_text().is_none() {
                    command.words.push(word);
                }
                command.words.extend(words);
                word = output(vec![Step::Pipeline(vec![command])]);
            } else if is_static && word.as_text().is_some() {
                word = unknown([]);
            } else if is_static || !is_path(name) {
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

    /// `[...]` with everything in it, or only the first one if there's no end.
    fn eat_brackets(&mut self) {
        let text = self.reader.text;
        let brackets = self.brackets.get_or_insert_with(|| {
            let mut open = Vec::new();
            let mut ends = HashMap::new();
            for (at, bracket) in text.match_indices(['[', ']']) {
                if bracket == "[" {
                    open.push(at);
                } else if let Some(start) = open.pop() {
                    ends.insert(start, at + 1);
                }
            }
            ends
        });
        let start = self.reader.at;
        self.reader.at = brackets.get(&start).copied().unwrap_or(start + 1);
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
        let end = rest.find(|char| ends_word(char) || "+-*/%=<>".contains(plain(char)));
        let word = rest[..end.unwrap_or(rest.len())].to_lowercase();
        // `64MB`
        let sizes = ["kb", "mb", "gb", "tb", "pb"];
        let number = sizes.iter().find_map(|size| word.strip_suffix(size));
        // `5L`, `5ul` and `5n`
        let number = number.unwrap_or(&word);
        let number = number
            .strip_suffix(['y', 's', 'l', 'n', 'd'])
            .unwrap_or(number);
        let number = number.strip_suffix('u').unwrap_or(number);
        number.parse::<f64>().is_ok() || number.starts_with("0x") || is_range(&word)
    }

    fn skip_spaces(&mut self) {
        loop {
            self.reader
                .eat_while(|char| char.is_whitespace() && !ends_line(char));
            if self.reader.eat("<#") {
                self.reader.eat_until("#>");
                continue;
            }
            // A backtick in front of a line end or a space takes it away.
            let after = self.reader.rest().strip_prefix('`');
            if !after.is_some_and(|after| after.starts_with(char::is_whitespace)) {
                return;
            }
            self.reader.next();
            if !self.reader.eat("\r\n") {
                self.reader.next();
            }
        }
    }

    /// The next character, or the plain one that it stands for.
    fn peek(&self) -> Option<char> {
        self.reader.peek().map(plain)
    }

    /// Skips `char`, or one that stands for it, if it comes next.
    fn eat(&mut self, char: char) -> bool {
        let is_next = self.peek() == Some(char);
        if is_next {
            self.reader.next();
        }
        is_next
    }

    /// Skips empty lines and comments, too.
    fn skip_lines(&mut self) {
        loop {
            self.skip_spaces();
            match self.reader.peek() {
                Some('#') => {
                    self.reader.eat_while(|char| !ends_line(char));
                }
                Some(next) if ends_line(next) => {
                    self.reader.next();
                }
                _ => return,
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
        && command.outputs.is_empty()
        && command.additions.is_empty()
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
        check(
            "a; b && c || d\ne | f |\n g",
            "a\nb\nc\nmaybe {d}\ne | f | g",
        );
        check("a `\n  b # c; d\ne <# f\n g #> h", "a b\ne h");
        // A lone `\r` is as good as any other line end.
        for end in ["\r", "\r\n"] {
            for script in [
                "a b\nc d",
                "a b # x\n\n#y\nc d",
                "a `\nb\nc d",
                "using x\na b\nc d",
                "a --% b\nc d",
                "a b\n| Out-Null; c d",
                "a @'\nb\n'@\nc @\"\nd\n\"@",
            ] {
                let with_these = show(&parse(&script.replace('\n', end), 0));
                assert_eq!(with_these, show(&parse(script, 0)), "{script}");
            }
        }
        // In a word, a backtick only takes the first half of this one.
        check("a b`\r\nc", "a b\nc");
        check("a b`\nc", "a b\\nc");
        // There are many other spaces. Some of them look like line ends, but only to Unicode.
        check(
            "a\u{a0}b\u{b}-c\u{2028}d #\u{85}e\nf\u{3000}#g\n.\u{2003}h ` i `\u{a0} j k#l",
            "a b -c d\nf\nh i j k#l",
        );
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
        check(
            "a --% b \"c | d\" $e; f && g --%h; i",
            "a b c | d $e; f\ng --%h\ni",
        );
        // These end where they end, and the name of a parameter has no escapes.
        check(
            "a 'b'c \"d\"'e' $f.g\\h $(i)j $k\\l 'm'#n\no",
            "a b c d e $f.g \\h $(i) j $k\\l m\no",
        );
        check(
            "a -b`\nc -d:$e -f: g -h.i -j\"k $l\" -m$n 7>o 2>p",
            "a -b`\nc -d:$e -f:g -h .i -jk $l -m$n 7>o > p",
        );
        check("a @'\n'@ b; c @\"\n\"@; d", "a '' b\nc ''\nd");
        check("echo a`;b", "echo a;b");
        // Quotes and dashes from a document. Inside a text they stay what they are.
        check(
            "a \u{2018}b; c\u{2019} \u{201c}d\u{2019} $e\u{201d} \u{201e}f\" 'g\u{201b}'h\u{201a}; i",
            "a b; c d\u{2019} $e f g'h\ni",
        );
        check(
            "a \u{2013}B \u{2014}c:d e\u{2013}f \u{2013}\u{2013}g; $h \u{2015}join \u{2018}i\u{2019}",
            "a -B -c:d e\u{2013}f \u{2013}\u{2013}g\nwrite-output ?{$h i}",
        );
        check(
            "a @\u{2018}\nb'@\n\u{2019}@; c @\u{201c} \nd\n'@\n\"@; e; & \u{201c}f\u{201d} g",
            "a b'@\nc d\\n'@\ne\nf g",
        );
        check(
            "$a\u{2013}\u{2013}\nb; $c \u{2013}= 1\nd",
            "write-output $a\nb\nc = $c 1\nd",
        );
        check(
            "64MB * 2 | a; 7zip b; 7pm c",
            "write-output ?{64MB 2} | a\n7zip b\n7pm c",
        );
        // What only looks like a comment, and brackets without an end.
        check(
            "$# a; b\n[\nc; [d",
            "write-output $# a\nb\n[\nc\nwrite-output d",
        );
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
            "a = 1\nb = $a\nd = 2\nc = $d\nx = $x 3",
        );
        check("$a, $b = 1, $c", "a = 1\nb = $c");
        check(
            "$a, $b = $c, $d = $env:E, $f = (g), 1; $h = $i += 2",
            "env:e = $(g)\nf = 1\nc = $env:e\nd = $f\na = $c\nb = $d\ni = $i 2\nh = $i",
        );
        check(
            "[a]::b = c d; $e.f() += g; $h = i && j k; $l = 'm' > n",
            "write-output ?{$(c d)}\nwrite-output ?{$(.f $e) $(g)}\nj k\nh = $(i)\n\
             l = $(write-output m > n)",
        );
        check(
            "$a = 2>'b c'; $d = @{ e = f || g }",
            "a = $(write-output 2 > b c)\nd = @{e=$(f); =$(g)}",
        );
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
        check(
            "rm ('{0}\\{1,2}{0}{x' -f $a, 'b'); '{0}' -f 'c' | d",
            "rm $(write-output $a\\b??)\nwrite-output c | d",
        );
        check(
            "$a['b'].c; $a[\"$b\"], $a[$b], $a[0], $a[",
            "write-output ?{$a.b}\nwrite-output $a.* $a.* $a $a",
        );
    }

    /// Within each other, copies would soon take up all memory.
    #[test]
    fn nothing_is_there_more_than_once() {
        for (start, end) in [
            ("$a = $b = (", ")"),
            ("$a, $b = $c, $d = (", "), 1"),
            ("$a, $b = (", ")"),
            ("'{0}{0}' -f (", ")"),
            ("$a = @{ b = $c = $d = (", ") }"),
        ] {
            let size = |levels: usize| {
                let script = format!("{}x{}", start.repeat(levels), end.repeat(levels));
                format!("{:?}", parse(&script, 0)).len()
            };
            assert!(size(12) < 3 * size(6), "{start}");
        }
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
             g=$( = $(write-output $h); maybe {i}; else {j})} | k",
        );
        check("$a = @{ b = 1 }; c @a", "a = @{b=1}\nc $a");
        check("a (b", "a $(b)");
        check("a b, 'c',\n $d e, {f}", "a (b c $d) e {f}");
        check("a {b},c {d}, {e} f", "a c f {b} {d} {e}");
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
        check(
            "(a)::b; (c)::d(e)",
            "write-output ?{$(a)}\nwrite-output $(::d $(c) e)",
        );
        check(
            "(a).ForEach({ rm $_ }).Where({ b }, 'First') | c",
            "write-output $(.Where $(.ForEach $(a) {rm $_}) First {b}) | c",
        );
    }

    #[test]
    fn structures_are_transparent() {
        check(
            "if (a) { b } elseif (c)\n{ d } else { e }; f",
            " = $(a)\nmaybe {b}\n = $(c)\nelse {d}\nelse {e}\nf",
        );
        check(
            "$a = if (b) { 'c' }\nelse if (d) { e } else { f }\ng",
            "a = $( = $(b); maybe {write-output c};  = $(d); else {e}; else {f})\ng",
        );
        check(
            "$a = foreach ($b in c) { d }; $e = try { f } catch { g }; h",
            "a = $(for b = $(c) {d})\ne = $(f; maybe {g})\nh",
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
            "i = 0\nwrite-output ?{$i 3}\nwrite-output $i\nfor i = 0 ? {a}",
        );
        check("try { a } catch [X] { b } finally { c }", "a\nmaybe {b}\nc");
        check(
            "try { cd a; b } catch { c }; d",
            "cd a\nmaybe {b}\nmaybe {c}\nd",
        );
        check(
            "cd a && b && c; d\nsl e && f",
            "cd a\nwent {b; c}\nd\nsl e\nwent {f}",
        );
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
            "switch -Regex ($a) { '^x' { b } $y { c }\n default { d } }; e",
            " = $(write-output $a)\nmaybe {b}\nelse {c}\nelse {d}\ne",
        );
        check("gci | % { rm $_ } | ? Name", "gci | % {rm $_} | ? Name");
        check("return a; exit 1", "a\nwrite-output 1");
        check(":a while (b) { c; continue a }", "b\nmaybe {c; a}");
        check("using module a; b\nclass c { d }; e", "b\n() {d}\ne");
        check("a & . b; c &. d; e &&. f", "(a)\nb\n(c)\nd\ne\nf");
        check("$i++\na\n$i--; b", "write-output $i\na\nwrite-output $i\nb");
    }
}
