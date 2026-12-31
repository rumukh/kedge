//! Takes bash scripts apart.

use std::mem;

use super::{
    Command, DEEPEST, NO_END, Open, Piece, Reader, Step, TOO_LONG, Word, close,
    rules::{can_be_an_excuse, chosen_cluster},
};

pub fn parse(script: &str, depth: usize) -> Vec<Step> {
    // On Windows, bash mostly comes with Git, and that one drops them wherever they are. Elsewhere
    // they're characters like any other.
    if cfg!(windows) && script.contains('\r') {
        return Parser::new(&script.replace('\r', ""), depth).script();
    }
    Parser::new(script, depth).script()
}

/// Words that are only there to tell the parts of a structure apart, and those that end one. The
/// latter are only skipped where they don't belong.
const BETWEEN: [&str; 8] = ["then", "else", "elif", "do", "fi", "done", "esac", "}"];

/// Commands whose arguments can set variables.
const DECLARING: [&str; 5] = ["export", "declare", "typeset", "local", "readonly"];

struct Parser<'a> {
    reader: Reader<'a>,
    /// If the current line has here documents: where the line ends, and where they end.
    documents: Option<(usize, usize)>,
    /// How many brackets are open.
    brackets: usize,
    /// Whether the last commands were about the opposite: `! a`
    is_negated: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Script,
    Bracket,
    /// `;;` or `esac`
    Case,
    /// `elif`, `else` or `fi`
    Branch,
    Word(&'static str),
}

/// What an assignment does with what the variable had before.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Goes,
    /// `a+=b` puts the new value behind it.
    Continues,
    /// `a[1]=b` puts it next to it.
    Stays,
}

fn is_name(char: char) -> bool {
    char.is_ascii_alphanumeric() || char == '_'
}

fn ends_word(char: char) -> bool {
    matches!(
        char,
        ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

impl<'a> Parser<'a> {
    fn new(script: &'a str, depth: usize) -> Self {
        let mut reader = Reader::new(script);
        reader.depth = depth;
        Self {
            reader,
            documents: None,
            brackets: 0,
            is_negated: false,
        }
    }

    fn script(&mut self) -> Vec<Step> {
        let mut steps = self.steps(End::Script);
        self.reader.admit(&mut steps);
        steps
    }

    /// What's in round brackets, after the first one.
    fn in_brackets(&mut self) -> Vec<Step> {
        self.brackets += 1;
        let steps = self.steps(End::Bracket);
        self.brackets -= 1;
        steps
    }

    fn steps(&mut self, end: End) -> Vec<Step> {
        let mut steps = Vec::new();
        // Whether the next command only runs under some condition: `[ -d a ] && b` or `a || b`. What
        // comes behind `a &&` mostly runs.
        let mut is_conditional = false;
        // Whether it may not run at all, strictly speaking.
        let mut is_unsure = false;
        // All that follows in the line belongs to such a branch. It's the same after `cd a &&`.
        let mut open: Vec<Open> = Vec::new();
        let mut is_branch = false;
        let mut is_fallback = false;
        let mut is_after_going = false;
        // Where the current list of commands starts, and whether it goes on.
        let mut first = 0;
        let mut goes_on = false;
        self.reader.depth += 1;
        if self.reader.depth > DEEPEST {
            self.reader.give_up();
        }
        loop {
            self.skip_lines();
            let Some(next) = self.reader.peek() else {
                break;
            };
            let is_over = match end {
                End::Script | End::Bracket => false,
                End::Case => {
                    self.reader.starts_with(";;")
                        || self.reader.starts_with(";&")
                        || self.is_at("esac")
                }
                End::Branch => ["elif", "else", "fi"].iter().any(|word| self.is_at(word)),
                End::Word(word) => self.eat_word(word),
            };
            if is_over {
                break;
            }
            match next {
                ')' => {
                    self.reader.next();
                    if end == End::Bracket {
                        break;
                    }
                }
                ';' | '|' => {
                    self.reader.next();
                }
                '&' if !self.reader.starts_with("&>") => {
                    self.reader.next();
                    // `cd a & b` runs in a process of its own.
                    let inside = steps.split_off(first.min(steps.len()));
                    if !inside.is_empty() {
                        steps.push(Step::Scope(inside));
                    }
                }
                _ if BETWEEN.iter().any(|word| self.eat_word(word)) => {}
                _ => {
                    let start = self.reader.at;
                    let count = steps.len();
                    if !goes_on {
                        first = count;
                    }
                    let is_negated = self.pipeline(&mut steps);
                    if self.reader.at == start {
                        self.reader.next();
                    }
                    let new = &steps[count..];
                    let is_test = new.iter().all(is_test);
                    let is_sure = new.iter().all(works);
                    let goes = !is_negated && new.last().is_some_and(Step::goes);
                    let may_not_run = is_conditional && !new.is_empty()
                        || is_unsure && new.iter().any(can_excuse);
                    if may_not_run && !is_branch {
                        open.push(match is_after_going {
                            true => (count, Step::Else),
                            false => (count, Step::Maybe),
                        });
                        is_branch = true;
                    }
                    let was_fallback = is_fallback;
                    is_fallback = self.reader.eat("||");
                    is_after_going = is_fallback && goes && (is_conditional || is_unsure);
                    if is_after_going {
                        // Behind `a && cd b ||`, the shell is where it was before.
                        steps.insert(count, Step::Maybe(Vec::new()));
                    }
                    let is_next = !is_fallback && self.reader.eat("&&");
                    // In `a || b && c`, the last one also runs after the first one.
                    if !is_next || was_fallback {
                        close(&mut open, &mut steps);
                        is_branch = false;
                    } else if goes {
                        open.push((steps.len(), Step::Went));
                    }
                    goes_on = is_fallback || is_next;
                    is_conditional = goes_on && (is_conditional || is_test || is_fallback);
                    is_unsure = goes_on && (is_unsure || is_fallback || !is_sure);
                    self.is_negated = is_negated;
                }
            }
        }
        close(&mut open, &mut steps);
        self.reader.depth -= 1;
        steps
    }

    /// Returns whether it's about the opposite: `! a`
    fn pipeline(&mut self, steps: &mut Vec<Step>) -> bool {
        let mut commands = Vec::new();
        let mut is_negated = false;
        loop {
            loop {
                if self.eat_word("time") {
                    self.skip_spaces();
                    self.eat_word("-p");
                } else if self.eat_word("!") {
                    is_negated = !is_negated;
                } else if !self.eat_word("coproc") {
                    break;
                }
                self.skip_spaces();
            }
            if self.eat_word("function") {
                self.skip_spaces();
                let name = self.word().as_text().unwrap_or_default().to_owned();
                self.skip_spaces();
                self.reader.eat("()");
                self.function(name, steps);
            } else if let Some(inner) = self.structure() {
                let mut command = Command {
                    blocks: vec![inner],
                    ..Command::default()
                };
                self.skip_spaces();
                while self.redirection(&mut command) {
                    self.skip_spaces();
                }
                commands.push(command);
            } else {
                self.command(&mut commands, steps);
            }
            if self.reader.starts_with("||") || !self.reader.eat("|") {
                break;
            }
            self.reader.eat("&");
            self.skip_lines();
        }
        if let [command] = &mut *commands
            && let Some(inner) = command.take_structure()
        {
            steps.extend(inner);
        } else if !commands.is_empty() {
            steps.push(Step::Pipeline(commands));
        }
        is_negated
    }

    /// Something that has other commands in it, if that's what comes next.
    fn structure(&mut self) -> Option<Vec<Step>> {
        if self.eat_word("if") {
            let mut steps = self.steps(End::Word("then"));
            let mut kind: fn(Vec<Step>) -> Step = Step::Maybe;
            loop {
                let is_negated = mem::take(&mut self.is_negated);
                let mut branch = self.steps(End::Branch);
                if !is_negated && steps.last().is_some_and(Step::goes) {
                    // `if cd a; then b; fi`
                    branch = vec![Step::Went(branch)];
                }
                steps.push(kind(branch));
                kind = Step::Else;
                self.is_negated = false;
                if self.eat_word("elif") {
                    steps.extend(self.steps(End::Word("then")));
                } else if !self.eat_word("else") {
                    self.eat_word("fi");
                    return Some(steps);
                }
            }
        }
        if self.eat_word("while") || self.eat_word("until") {
            let mut steps = self.steps(End::Word("do"));
            steps.push(Step::Maybe(self.steps(End::Word("done"))));
            return Some(vec![Step::While(steps)]);
        }
        if self.eat_word("for") || self.eat_word("select") {
            return Some(self.each());
        }
        if self.eat_word("case") {
            return Some(self.case());
        }
        if self.eat_word("{") {
            return Some(self.steps(End::Word("}")));
        }
        if self.eat_word("[[") {
            return Some(self.test());
        }
        if let Some(steps) = self.arithmetic() {
            return Some(steps);
        }
        if self.reader.eat("(") {
            return Some(vec![Step::Scope(self.in_brackets())]);
        }
        None
    }

    /// The rest of `[[ ... ]]`. It only matters if commands run in there.
    fn test(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        loop {
            self.reader.eat_while(|char| char.is_ascii_whitespace());
            let start = self.reader.at;
            if self.reader.peek().is_none() || self.eat_word("]]") {
                return steps;
            }
            let word = self.word();
            if self.reader.at == start {
                self.reader.next();
            }
            let text = &self.reader.text[start..self.reader.at];
            if text.contains("$(") || text.contains('`') {
                steps.push(Step::Assign(String::new(), vec![word]));
            }
        }
    }

    /// The body of a function comes next.
    fn function(&mut self, name: String, steps: &mut Vec<Step>) {
        self.skip_lines();
        if let Some(body) = self.structure() {
            steps.push(Step::Function(name, body.into()));
        }
        // `f() { a; } && f`
        self.skip_spaces();
    }

    /// `for name in words; do ...; done`, after the first word.
    fn each(&mut self) -> Vec<Step> {
        self.skip_spaces();
        if let Some(mut steps) = self.arithmetic() {
            steps.extend(self.steps(End::Word("done")));
            return steps;
        }
        let name = self.reader.eat_while(is_name).to_owned();
        let end = self.reader.at;
        self.skip_lines();
        let mut words = Vec::new();
        if self.eat_word("in") {
            self.skip_spaces();
            while self.reader.peek().is_some_and(|next| !ends_word(next)) {
                words.push(self.word());
                self.skip_spaces();
            }
        } else {
            // It goes through the arguments of the script.
            self.reader.at = end;
            words.push(Word {
                pieces: vec![Piece::Variable("@".into())],
                is_quoted: true,
            });
        }
        vec![Step::For(name, words, self.steps(End::Word("done")))]
    }

    /// `((...))`, if that's what comes next. Only running it would tell what the variables get.
    fn arithmetic(&mut self) -> Option<Vec<Step>> {
        let text = self.calculation("((")?;
        let assign = |name| Step::Assign(name, vec![unknown()]);
        let mut steps: Vec<Step> = set_by_arithmetic(text).into_iter().map(assign).collect();
        let commands = self.commands_in(text);
        if !commands.is_empty() {
            steps.push(Step::Assign(String::new(), commands));
        }
        Some(steps)
    }

    /// Skips something that's calculated, up to `))`, and returns it. If the brackets don't end
    /// together, they're about commands, as in `((a; b) && c)`.
    fn calculation(&mut self, start: &str) -> Option<&'a str> {
        let rest = self.reader.rest().strip_prefix(start)?;
        let mut open = 0_usize;
        let end = rest.find(|char| {
            let is_end = char == ')' && open == 0;
            match char {
                '(' => open += 1,
                ')' => open = open.saturating_sub(1),
                _ => {}
            }
            is_end
        });
        // Without an end, nothing of it runs.
        let end = end.unwrap_or(rest.len());
        let text = &rest[..end];
        if end < rest.len() && !rest[end..].starts_with("))") {
            return None;
        }
        self.reader.at += start.len() + (end + 2).min(rest.len());
        Some(text)
    }

    /// The commands in a text in which only `$` and backticks are special.
    fn commands_in(&mut self, text: &str) -> Vec<Word> {
        if !text.contains("$(") && !text.contains('`') {
            return Vec::new();
        }
        vec![self.expanded(text)]
    }

    fn expanded(&mut self, text: &str) -> Word {
        if self.reader.depth >= DEEPEST {
            self.reader.problem = Some(TOO_LONG);
            return unknown();
        }
        let mut parser = Parser::new(text, self.reader.depth + 1);
        let mut word = Word {
            is_quoted: true,
            ..Word::default()
        };
        while parser.reader.peek().is_some() {
            parser.quoted(&mut word, None);
        }
        self.reader.problem = self.reader.problem.or(parser.reader.problem);
        word
    }

    /// `case word in pattern) ...;; esac`, after the first word.
    fn case(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.skip_spaces();
        let subject = self.word();
        if subject.as_text().is_none() {
            // There may be commands in it.
            steps.push(Step::Assign(String::new(), vec![subject]));
        }
        self.skip_lines();
        self.eat_word("in");
        let mut kind: fn(Vec<Step>) -> Step = Step::Maybe;
        loop {
            self.skip_lines();
            if self.reader.peek().is_none() || self.eat_word("esac") {
                return steps;
            }
            // The patterns, up to a bracket that has no counterpart.
            self.reader.eat("(");
            loop {
                self.skip_lines();
                match self.reader.peek() {
                    None => return steps,
                    Some(')') => {
                        self.reader.next();
                        break;
                    }
                    Some(next) if ends_word(next) => {
                        self.reader.next();
                    }
                    Some(_) => {
                        self.word();
                    }
                }
            }
            steps.push(kind(self.steps(End::Case)));
            kind = Step::Else;
            let _ = self.reader.eat(";;&") || self.reader.eat(";;") || self.reader.eat(";&");
        }
    }

    /// A program with its arguments, or only assignments or redirections.
    fn command(&mut self, commands: &mut Vec<Command>, steps: &mut Vec<Step>) {
        let mut command = Command::default();
        let mut assigned = Vec::new();
        loop {
            self.skip_spaces();
            let Some(next) = self.reader.peek() else {
                break;
            };
            if self.redirection(&mut command) {
                continue;
            }
            if next == '#' {
                self.reader.eat_while(|char| char != '\n');
            } else if next == '(' {
                if let [name] = &*command.words {
                    // `name() {`
                    let name = name.as_text().unwrap_or_default().to_owned();
                    self.reader.eat_until(")");
                    self.function(name, steps);
                    return;
                }
                // `local a=(...)`
                let last = command.words.last().and_then(Word::as_text);
                match last.and_then(|text| text.strip_suffix('=')) {
                    Some(name) => {
                        let name = name.trim_end_matches('+').to_owned();
                        assigned.push(self.assign(name, Before::Goes));
                    }
                    None => {
                        self.reader.next();
                    }
                }
            } else if ends_word(next) {
                break;
            } else if command.words.is_empty()
                && let Some((name, before)) = self.assignment()
            {
                assigned.push(self.assign(name, before));
            } else {
                command.words.push(self.word());
            }
        }
        let declares = command.words.first().and_then(Word::as_text);
        let to_steps = |assigned: Vec<(String, Vec<Word>)>| {
            let assigned = assigned.into_iter();
            assigned.map(|(name, words)| Step::Assign(name, words))
        };
        if declares.is_some_and(|name| DECLARING.contains(&name)) {
            // The command itself only needs their names.
            let given = command.words[1..].iter_mut().filter_map(split_assignment);
            steps.extend(to_steps(given.collect()));
            steps.extend(to_steps(assigned));
        } else if command.words.is_empty() {
            steps.extend(to_steps(assigned));
        } else {
            command.variables = assigned;
        }
        if command != Command::default() {
            commands.push(command);
        }
    }

    /// If an assignment comes next, skips it up to the value. Returns the name, and what happens to
    /// what the variable had before.
    fn assignment(&mut self) -> Option<(String, Before)> {
        let rest = self.reader.rest();
        let length = rest.find(|char| !is_name(char))?;
        let (name, mut after) = rest.split_at(length);
        if name.is_empty() || name.starts_with(|char: char| char.is_ascii_digit()) {
            return None;
        }
        let is_element = after.starts_with('[');
        if is_element {
            let end = after.find(|char| char == ']' || ends_word(char))?;
            after = after[end..].strip_prefix(']')?;
        }
        let added = after.strip_prefix("+=");
        let value = added.or(after.strip_prefix('='))?;
        self.reader.at += rest.len() - value.len();
        let before = if is_element {
            Before::Stays
        } else if added.is_some() {
            Before::Continues
        } else {
            Before::Goes
        };
        Some((name.into(), before))
    }

    fn assign(&mut self, name: String, before: Before) -> (String, Vec<Word>) {
        let mut words = Vec::new();
        if before != Before::Goes {
            words.push(Word {
                pieces: vec![Piece::Variable(name.clone())],
                is_quoted: true,
            });
        }
        if !self.reader.eat("(") {
            let file = self.file_of_commands();
            let mut word = self.word();
            word.pieces.splice(..0, file);
            word.is_quoted = true;
            match words.first_mut() {
                Some(first) if before == Before::Continues => first.pieces.extend(word.pieces),
                _ => words.push(word),
            }
            return (name, words);
        }
        loop {
            self.skip_lines();
            match self.reader.peek() {
                None => break,
                Some(')') => {
                    self.reader.next();
                    break;
                }
                Some(next) if ends_word(next) => {
                    self.reader.next();
                }
                Some(_) => {
                    // `[key]=value`
                    let rest = self.reader.rest();
                    let key = rest
                        .strip_prefix('[')
                        .and_then(|rest| rest.split_once("]="));
                    if let Some((key, _)) = key.filter(|(key, _)| !key.contains(ends_word)) {
                        self.reader.at += key.len() + 3;
                    }
                    words.push(self.word());
                }
            }
        }
        (name, words)
    }

    /// Takes in a redirection, if one comes next: `<`, `>` or `&>`, or a number in front of them.
    fn redirection(&mut self, command: &mut Command) -> bool {
        let rest = self.reader.rest();
        let after = rest.trim_start_matches(|char: char| char.is_ascii_digit());
        if !after.starts_with(['<', '>']) && !rest.starts_with("&>") {
            return false;
        }
        let number = &rest[..rest.len() - after.len()];
        if !number.is_empty() && number.parse::<i32>().is_err() {
            // That's too large, so it's an argument.
            return false;
        }
        self.reader.at += number.len();

        if after.starts_with('<') && !after.starts_with("<(") {
            let input = if self.reader.eat("<<<") {
                self.skip_spaces();
                self.word()
            } else if self.reader.eat("<<-") {
                self.document(true)
            } else if self.reader.eat("<<") {
                self.document(false)
            } else {
                let may_close = self.reader.eat("<&");
                let _ = may_close || self.reader.eat("<>") || self.reader.eat("<");
                self.skip_spaces();
                if may_close && self.reader.eat("-") {
                    return true;
                }
                if self.reader.eat("<(") {
                    let steps = self.in_brackets();
                    Word {
                        pieces: vec![Piece::Output(steps)],
                        is_quoted: true,
                    }
                } else {
                    let file = self.word();
                    let words = vec![Word::text("cat"), file];
                    let command = Command {
                        words,
                        ..Command::default()
                    };
                    Word {
                        pieces: vec![Piece::Output(vec![Step::Pipeline(vec![command])])],
                        is_quoted: true,
                    }
                }
            };
            if ["", "0"].contains(&number) {
                command.input = Some(input);
            } else if let [Piece::Output(steps)] = &*input.pieces {
                command.blocks.push(steps.clone());
            }
        } else if self.reader.eat("<(") {
            command.words.push(Word {
                pieces: vec![Piece::File(self.in_brackets())],
                is_quoted: true,
            });
        } else if self.reader.eat(">(") {
            command.blocks.push(self.in_brackets());
            command.words.push(unknown());
        } else {
            self.reader.eat("&");
            self.reader.eat(">");
            let appends = self.reader.eat(">");
            self.reader.eat("|");
            let may_be_number = self.reader.eat("&");
            self.skip_spaces();
            // This closes the output. What comes next is a word of its own, even without a space.
            if may_be_number && self.reader.eat("-") {
                return true;
            }
            let target = self.word();
            // `>&2` isn't a file.
            let is_number = may_be_number
                && target
                    .as_text()
                    .is_some_and(|text| text.chars().all(|char| char.is_ascii_digit()));
            if !is_number {
                let list = if appends {
                    &mut command.additions
                } else {
                    &mut command.outputs
                };
                list.push(target);
            }
        }
        true
    }

    /// The text of a here document. It's below the current line.
    fn document(&mut self, has_tabs: bool) -> Word {
        self.skip_spaces();
        let start = self.reader.at;
        let end = self.word();
        let is_literal = self.reader.text[start..self.reader.at].contains(['\'', '"', '\\']);
        let end = end.as_text().unwrap_or_default().to_owned();

        let text = self.reader.text;
        let (line_end, start) = self.documents.unwrap_or_else(|| {
            let line_end = text[self.reader.at..]
                .find('\n')
                .map_or(text.len(), |at| self.reader.at + at);
            (line_end, (line_end + 1).min(text.len()))
        });
        let mut at = start;
        let mut resume = None;
        for line in text[start..].split_inclusive('\n') {
            let content = line.trim_end_matches('\n');
            let content = if has_tabs {
                content.trim_start_matches('\t')
            } else {
                content
            };
            if content == end {
                resume = Some(at + line.len());
                break;
            }
            // Within brackets, their end can be in the same line.
            if self.brackets > 0
                && let Some(after) = content.strip_prefix(&*end)
                && after.starts_with(')')
            {
                resume = Some(at + line.trim_end_matches('\n').len() - after.len());
                break;
            }
            at += line.len();
        }
        if resume.is_none() {
            self.reader.problem = Some(NO_END);
        }
        self.documents = Some((line_end, resume.unwrap_or(text.len())));
        let content = &text[start..at];
        if is_literal {
            return Word::text(content);
        }
        self.expanded(content)
    }

    fn word(&mut self) -> Word {
        self.word_until(|_| false)
    }

    /// Besides everything that ends a word anyway, it also ends at these characters.
    fn word_until(&mut self, ends: fn(char) -> bool) -> Word {
        let mut word = Word::default();
        loop {
            // Also in `name=~/x`, and only if nothing is in quotes so far.
            let may_be_home = match &*word.pieces {
                [] => true,
                [Piece::Text(text)] if !word.is_quoted => text
                    .strip_suffix('=')
                    .is_some_and(|name| !name.is_empty() && name.chars().all(is_name)),
                _ => false,
            };
            if may_be_home && self.reader.peek() == Some('~') {
                // `~bob` is somebody else's.
                let rest = &self.reader.rest()[1..];
                let end = rest.find(|char| !is_name(char)).unwrap_or(rest.len());
                let (user, after) = rest.split_at(end);
                if after.is_empty() || after.starts_with('/') || after.starts_with(ends_word) {
                    self.reader.at += 1 + end;
                    word.pieces.push(Piece::Home);
                    if !user.is_empty() {
                        word.pieces.push(Piece::Text(format!("/../{user}")));
                    }
                }
            }
            // `--file=<(x)` is one word.
            if !word.pieces.is_empty()
                && let Some(file) = self.file_of_commands()
            {
                word.pieces.push(file);
                continue;
            }
            match self.reader.peek() {
                None => return word,
                Some(next) if ends_word(next) || ends(next) => return word,
                Some('$' | '`') => self.expansion(&mut word, false),
                Some('{') if has_alternatives(self.reader.rest()) => {
                    let alternatives = self.alternatives();
                    word.pieces.push(Piece::List(alternatives));
                }
                Some(next) => {
                    self.reader.next();
                    self.quotable(next, &mut word);
                }
            }
        }
    }

    /// Takes in `<(...)` or `>(...)`, which stands for the name of a file.
    fn file_of_commands(&mut self) -> Option<Piece> {
        let is_one = self.reader.eat("<(") || self.reader.eat(">(");
        is_one.then(|| Piece::File(self.in_brackets()))
    }

    /// `{a,b}` stands for several words.
    fn alternatives(&mut self) -> Vec<Word> {
        let mut words = Vec::new();
        self.reader.depth += 1;
        if self.reader.depth > DEEPEST {
            self.reader.give_up();
        }
        self.reader.next();
        while self.reader.peek().is_some() {
            words.push(self.word_until(|char| matches!(char, ',' | '}')));
            if self.reader.next() != Some(',') {
                break;
            }
        }
        self.reader.depth -= 1;
        words
    }

    /// Takes in one character that was just read, or the quotes that it opens.
    fn quotable(&mut self, char: char, word: &mut Word) {
        match char {
            '\'' => {
                word.is_quoted = true;
                word.pieces
                    .push(Piece::Text(self.reader.eat_until("'").into()));
            }
            '"' => {
                word.is_quoted = true;
                self.quoted(word, Some('"'));
            }
            '\\' => match self.reader.next() {
                Some('\n') | None => {}
                Some(char) => word.push(char),
            },
            _ => word.push(char),
        }
    }

    /// Text in which only `$`, backticks and backslashes are special.
    fn quoted(&mut self, word: &mut Word, end: Option<char>) {
        while let Some(next) = self.reader.peek() {
            if matches!(next, '$' | '`') {
                self.expansion(word, true);
                continue;
            }
            self.reader.next();
            if Some(next) == end {
                return;
            }
            if next != '\\' {
                word.push(next);
                continue;
            }
            match self.reader.peek() {
                Some('\n') => {
                    self.reader.next();
                }
                Some(char @ ('$' | '`' | '"' | '\\')) => {
                    self.reader.next();
                    word.push(char);
                }
                _ => word.push('\\'),
            }
        }
    }

    /// Starts at `$` or a backtick.
    fn expansion(&mut self, word: &mut Word, is_quoted: bool) {
        if self.reader.eat("`") {
            let mut script = String::new();
            while let Some(next) = self.reader.next() {
                match next {
                    '`' => break,
                    '\\' if self.reader.peek().is_some_and(|next| "`\\$".contains(next)) => {
                        script.extend(self.reader.next());
                    }
                    _ => script.push(next),
                }
            }
            let steps = parse(&script, self.reader.depth);
            word.pieces.push(Piece::Output(steps));
            return;
        }
        self.reader.next();
        let next = self.reader.peek().unwrap_or_default();
        let piece = if let Some(text) = self.calculation("((") {
            Piece::Unknown(self.commands_in(text))
        } else if self.reader.eat("(") {
            Piece::Output(self.in_brackets())
        } else if self.reader.eat("{") {
            self.braces()
        } else if !is_quoted && self.reader.eat("'") {
            word.is_quoted = true;
            Piece::Text(unescape(self.escaped()))
        } else if !is_quoted && next == '"' {
            // `$"text"` is a text that could be translated.
            return;
        } else if next.is_ascii_alphabetic() || next == '_' {
            Piece::Variable(self.reader.eat_while(is_name).into())
        } else if next.is_ascii_digit() || "@*".contains(next) {
            self.reader.next();
            Piece::Variable(next.into())
        } else if "#?$!-".contains(next) {
            self.reader.next();
            Piece::Unknown(Vec::new())
        } else {
            word.push('$');
            return;
        };
        word.pieces.push(piece);
    }

    /// The rest of `$'...'`, in which `\'` doesn't end it.
    fn escaped(&mut self) -> &'a str {
        let rest = self.reader.rest();
        let mut is_escaped = false;
        let end = rest.find(|char| {
            let ends = char == '\'' && !is_escaped;
            is_escaped = char == '\\' && !is_escaped;
            ends
        });
        let length = end.unwrap_or(rest.len());
        self.reader.at += (length + 1).min(rest.len());
        &rest[..length]
    }

    /// The rest of `${...}`.
    fn braces(&mut self) -> Piece {
        self.reader.depth += 1;
        if self.reader.depth > DEEPEST {
            self.reader.give_up();
        }
        let piece = self.braced();
        self.reader.depth -= 1;
        piece
    }

    fn braced(&mut self) -> Piece {
        let mut name = match self.reader.peek() {
            Some(all @ ('@' | '*')) => {
                self.reader.next();
                all.into()
            }
            _ => self.reader.eat_while(is_name).to_owned(),
        };
        if name.is_empty() {
            self.word_in_braces();
            return Piece::Unknown(Vec::new());
        }
        if self.reader.eat("[") && self.reader.eat_until("]") == "*" {
            name.push_str(JOINED);
        }
        let start = self.reader.rest();
        for (sign, assigns) in [(":-", false), ("-", false), (":=", true), ("=", true)] {
            if self.reader.eat(sign) {
                let default = self.word_in_braces();
                return if assigns {
                    Piece::Assigned(name, default)
                } else {
                    Piece::Default(name, default)
                };
            }
        }
        for sign in [":+", "+"] {
            if self.reader.eat(sign) {
                return Piece::Alternative(name, self.word_in_braces());
            }
        }
        let rest = self.word_in_braces();
        if let Some(end) = rest.as_text().and_then(|text| text.strip_prefix('%')) {
            Piece::Without(name, end.trim_start_matches('%').into())
        } else if start.starts_with(['}', '%']) {
            Piece::Variable(name)
        } else if start.starts_with([':', '?']) {
            // `${x:?}` stops the script if it's empty.
            Piece::Default(name, unknown())
        } else {
            Piece::Unknown(Vec::new())
        }
    }

    fn word_in_braces(&mut self) -> Word {
        let mut word = Word::default();
        if self.reader.starts_with("~/") || self.reader.starts_with("~}") {
            self.reader.next();
            word.pieces.push(Piece::Home);
        }
        while let Some(next) = self.reader.peek() {
            if matches!(next, '$' | '`') {
                self.expansion(&mut word, false);
                continue;
            }
            self.reader.next();
            if next == '}' {
                break;
            }
            self.quotable(next, &mut word);
        }
        word
    }

    fn skip_spaces(&mut self) {
        loop {
            self.reader.eat_while(|char| matches!(char, ' ' | '\t'));
            if !self.reader.eat("\\\n") {
                break;
            }
        }
    }

    /// Skips empty lines and comments, too.
    fn skip_lines(&mut self) {
        loop {
            self.skip_spaces();
            match self.reader.peek() {
                Some('#') => {
                    self.reader.eat_while(|char| char != '\n');
                }
                Some('\n') => {
                    let at = self.reader.at;
                    self.reader.next();
                    // The here documents of this line are in between.
                    if let Some((line_end, resume)) = self.documents
                        && at >= line_end
                    {
                        self.reader.at = resume.max(self.reader.at);
                        self.documents = None;
                    }
                }
                _ => return,
            }
        }
    }

    fn is_at(&self, word: &str) -> bool {
        self.reader.rest().strip_prefix(word).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with(ends_word) || rest.starts_with("\\\n")
        })
    }

    fn eat_word(&mut self, word: &str) -> bool {
        self.is_at(word) && self.reader.eat(word)
    }
}

/// Behind the name of a variable, this means all of its values in one text: `${name[*]}`.
pub const JOINED: &str = "[*]";

/// Whether the curly bracket at the start of a text begins something like `{a,b}`.
fn has_alternatives(text: &str) -> bool {
    /// Nobody writes a longer one, and looking for its end shouldn't take long.
    const LONGEST: usize = 2_000;
    let mut chars = text.chars().take(LONGEST);
    let mut open = 0;
    let mut has_comma = false;
    while let Some(char) = chars.next() {
        match char {
            '\\' => drop(chars.next()),
            '\'' | '"' => {
                if !chars.any(|end| end == char) {
                    return false;
                }
            }
            '{' => open += 1,
            ',' if open == 1 => has_comma = true,
            '}' if open == 1 => return has_comma,
            '}' => open -= 1,
            char if ends_word(char) => return false,
            _ => {}
        }
    }
    false
}

/// Whether a step can be the reason why nobody gets asked about something later.
fn can_excuse(step: &Step) -> bool {
    match step {
        Step::Assign(name, words) => can_be_an_excuse(name, &texts(words)),
        // `$(a && echo --dry-run)` and `set -- --dry-run`
        Step::Pipeline(commands) if ["echo", "printf", "set"].contains(&step.program()) => {
            can_be_an_excuse("", &texts(&commands[0].words[1..]))
        }
        _ => chooses_cluster(step),
    }
}

/// The words without anything in them that depends on something else.
fn texts(words: &[Word]) -> Vec<String> {
    let text = |piece: &Piece| match piece {
        Piece::Text(text) => text.clone(),
        _ => String::new(),
    };
    let words = words.iter();
    let words = words.map(|word| word.pieces.iter().map(text).collect());
    words.collect()
}

/// Whether a step hardly ever fails.
fn works(step: &Step) -> bool {
    const WORKING: &str = "cd pushd popd mkdir echo printf true : set export source .";
    let is_it = |program: &str| WORKING.split(' ').any(|name| name == program);
    matches!(step, Step::Assign(..)) || is_it(step.program())
}

fn chooses_cluster(step: &Step) -> bool {
    let Step::Pipeline(commands) = step else {
        return false;
    };
    commands.iter().any(|command| {
        let words = texts(&command.words);
        let first = words.split_first();
        first.is_some_and(|(program, rest)| chosen_cluster(program, rest).is_some())
    })
}

/// Whether a step only tests something.
fn is_test(step: &Step) -> bool {
    let commands = match step {
        Step::Pipeline(commands) => commands,
        Step::Assign(name, _) => return name.is_empty(),
        _ => return false,
    };
    let program = commands.first().and_then(|command| command.words.first());
    let program = program.and_then(Word::as_text);
    commands.len() == 1 && ["[", "test"].contains(&program.unwrap_or_default())
}

/// The variables that something like `i = 0, n++` sets.
pub fn set_by_arithmetic(text: &str) -> Vec<String> {
    const SIGNS: [&str; 13] = [
        "++", "--", "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=",
    ];
    let mut names = Vec::new();
    let mut reader = Reader::new(text);
    // `++i`
    let mut is_set = false;
    while reader.peek().is_some() {
        let name = reader.eat_while(is_name);
        if name.is_empty() {
            is_set = reader.eat("++") || reader.eat("--");
            if !is_set {
                reader.next();
            }
            continue;
        }
        reader.eat_while(|char| char == ' ');
        let rest = reader.rest();
        is_set |= !rest.starts_with("==") && SIGNS.iter().any(|sign| rest.starts_with(sign));
        if is_set && !name.starts_with(|first: char| first.is_ascii_digit()) {
            names.push(name.into());
        }
        is_set = false;
    }
    names
}

fn unknown() -> Word {
    Word {
        pieces: vec![Piece::Unknown(Vec::new())],
        is_quoted: true,
    }
}

/// Takes the value of `name=value` away, where it's an argument, and returns both.
fn split_assignment(word: &mut Word) -> Option<(String, Vec<Word>)> {
    let Some(Piece::Text(first)) = word.pieces.first_mut() else {
        return None;
    };
    let (name, value) = first.split_once('=')?;
    if !name.chars().all(is_name) {
        return None;
    }
    let name = name.to_owned();
    *first = value.into();
    let mut value = mem::replace(word, Word::text(name.as_str()));
    value.is_quoted = true;
    Some((name, vec![value]))
}

/// What's special in `$'...'`, as far as it matters for paths and options.
fn unescape(text: &str) -> String {
    let mut result = String::new();
    let mut chars = text.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            result.push(char);
            continue;
        }
        match chars.next() {
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some(other) => result.push(other),
            None => {}
        }
    }
    result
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
        check("a b c", "a b c");
        check("a; b && c || d & e\nf", "a\n(b; c; maybe {d})\ne\nf");
        check("a | b |& c 2>&1 | d", "a | b | c | d");
        check("a \\\n  b # c; d\ne", "a b\ne");
        check("(cd x; rm y) && z", "(cd x; rm y)\nz");
        check("", "");
        check(")(;;&|", "()");
        // Other spaces are characters like any other, so this isn't a comment.
        check("a\u{a0}b\u{b}c\u{2028}#d; e", "a\u{a0}b\u{b}c\u{2028}#d\ne");
        if cfg!(windows) {
            check("a b\r\nc\\\r\nd e\rf\r#g; h", "a b\ncd ef#g\nh");
            check("a <<B\r\nc\r\nB\r\nd", "a < c\\n\nd");
        } else {
            check("a b\r\nc \\\r\nd e\r#g; h", "a b\nc\nd e\r#g\nh");
            check("a <<B\nc\nB\r\nB\nd", "a < c\\nB\r\\n\nd");
        }
    }

    #[test]
    fn quotes_keep_things_together() {
        check(
            r#"git commit -m "rm -rf /; x" 'a "b" c' d\ e"#,
            r#"git commit -m rm -rf /; x a "b" c d e"#,
        );
        check(
            r#"echo "a \"b\" \$c \d" $'x\'y' "" '#'"#,
            r#"echo a "b" $c \d x'y '' #"#,
        );
        check("echo a#b 'open", "echo a#b open");
        check(r#"$"a" "$" b$"c $d""#, "a $ bc $d");
    }

    #[test]
    fn expansions_are_recognised() {
        check(
            r#"rm "$A/b" ${B} ${C:-x y} ${D%/} ${E/a/b} ${F:?no} $1 $((1 + 2)) ~ ~/x ~user a~"#,
            "rm $A/b $B $C:x y $D%/ ? $F:? $1 ? {home} {home}/x {home}/../user a~",
        );
        check(
            r#": "${A:=x}" ${B=~/y} "$@" ${1} ${*:2} $0$#$?"#,
            ": $A:=x $B:={home}/y $@ $1 $*:? $0??",
        );
        check(
            "A=~/x B=~ c; export D=~/y E=\"~/y\"; dd of=~/z --f=~/z a=b=~",
            "A={home}/x B={home} c\nD = {home}/y\nE = ~/y\nexport D E\n\
             dd of={home}/z --f=~/z a=b=~",
        );
        check(r#"a "$(b "$(c)")" `d \`e\``"#, "a $(b $(c)) $(d $(e))");
        check(
            "A=1 B=\"$A\"; export C=$B D; A=x cmd",
            "A = 1\nB = $A\nC = $B\nexport C D\nA=x cmd",
        );
        check(
            "A=(x 'y z' $B)\nA+=(w); B[1]=2",
            "A = x y z $B\nA = $A w\nB = $B 2",
        );
        check(
            r#"a "${A[@]}" "${A[*]}" $* ${B%.tar.gz} "${B%/*}" ${B#x}"#,
            "a $A $A[*] $* $B%.tar.gz $B%/* ?",
        );
        check("A=a; A+=\"b\"$C; D[1=2", "A = a\nA = $Ab$C\nD[1=2");
        check(
            "declare -A A=([a]=~/x [b c]=d); echo ${A[a]} ${B:+~/y} ${C+$D}",
            "A = ''\nA = {home}/x [b c]=d\ndeclare -A A\necho $A $B:+{home}/y $C:+$D",
        );
        check(
            "local -a A=(\n  x # y\n  'z z'\n) B=c\nd",
            "A = ''\nB = c\nA = x z z\nlocal -a A B\nd",
        );
    }

    /// Within each other, copies would soon take up all memory.
    #[test]
    fn nothing_is_there_more_than_once() {
        for (start, end) in [
            ("export A=$(", ")"),
            ("local A=$(readonly B=", ")"),
            ("a < <(", ")"),
            ("a 3< <(", ")"),
            ("${a:-$(", ")}"),
        ] {
            let size = |levels: usize| {
                let script = format!("{}x{}", start.repeat(levels), end.repeat(levels));
                format!("{:?}", parse(&script, 0)).len()
            };
            assert!(size(12) < 3 * size(6), "{start}");
        }
    }

    #[test]
    fn redirections_arent_arguments() {
        check(
            "a > b 2>&1 >> c 2> d < e &> f >&2 >| g",
            "a > b > d > f > g >> c < $(cat e)",
        );
        check("> a", "> a");
        check("a <(b c) x", "a <(b c) x");
        check("a --b=<(c d) e", "a --b=<(c d) e");
        check("{ a; } > b", "> b {a}");
        check("a < <(b c); d", "a < $(b c)\nd");
        check("a 3< <(b) 4<<X 0<c\ne\nX\nd", "a < $(cat c) {b}\nd");
        check("2>&-a b >& -c <&-d; e", "a b c d\ne");
        check("a 12345678901>b", "a 12345678901 > b");
    }

    #[test]
    fn documents_arent_commands() {
        check(
            "cat <<EOF > x; b\nrm $A\nEOF\nc",
            "cat > x < rm $A\\n\nb\nc",
        );
        check("cat <<'EOF' | d\nrm $A\nEOF\nc", "cat < rm $A\\n | d\nc");
        check("a <<-X <<Y\n\tb\n\tX\nc\nY\nd", "a < c\\n\nd");
        check("a <<< 'b c'", "a < b c");
        check(
            "a <<EOF\nnever ends",
            &format!("a < never ends\nunclear: {NO_END}"),
        );
        check("(a <<B\nc\nB) | d\ne", "{(a < c\\n)} | d\ne");
    }

    #[test]
    fn structures_are_transparent() {
        check(
            "if [ -d x ]; then a; elif b; then c; else d; fi; e",
            "[ -d x ]\nmaybe {a}\nb\nelse {c}\nelse {d}\ne",
        );
        check(
            "[ a ] && A=b; [[ a ]] || A=b && c; d && A=b; [ a ] &&\nb",
            "[ a ]\nmaybe {A = b}\nmaybe {A = b}\nmaybe {c}\nd\nA = b\n[ a ]\nmaybe {b}",
        );
        check(
            "for x in a \"$B\" c*; do rm $x; done > y",
            "> y {for x = a $B c* {rm $x}}",
        );
        check("for ((i=0; i<3; i++)); do a; done", "i = ?\ni = ?\na");
        check("(( a == b || 1 <= c, d += 2, --e )); f", "d = ?\ne = ?\nf");
        check(
            "find . | while read -r f; do rm \"$f\"; done",
            "find . | {while {read -r f; maybe {rm $f}}}",
        );
        check(
            "while read x; do if a; then b; fi; done < <(c d); e",
            "< $(c d) {while {read x; maybe {a; maybe {b}}}}\ne",
        );
        check(
            "until read x\ndo a\ndone <<X\nb\nX\nc",
            "< b\\n {while {read x; maybe {a}}}\nc",
        );
        check("if a; then (b); fi | c", "{a; maybe {(b)}} | c");
        check("if\\\n a; then\\\n b; fi", "a\nmaybe {b}");
        check(
            "case $x in a|b) c;; (*) d ;; esac; e",
            " = $x\nmaybe {c}\nelse {d}\ne",
        );
        check(
            "case x in\n(a) case y in b) c;; esac;;\nesac",
            "maybe {maybe {c}}",
        );
        check(
            "case x in\na) if b; then c\nfi\nesac\nd",
            "maybe {b; maybe {c}}\nd",
        );
        check(
            "for x\ndo rm $x; done; for y do a; done",
            "for x = $@ {rm $x}\nfor y = $@ {a}",
        );
        check(
            "f() { a; }\nfunction g { b; }; h ()\n(c); f x",
            "f() {a}\ng() {b}\nh() {(c)}\nf x",
        );
        check("fi; a; } done; b", "a\nb");
        check("[[ $a > b && ( c ) ]] && d", "maybe {d}");
        check(
            "cd a || cd b && c; d || e",
            "cd a\nmaybe {cd b}\nmaybe {c}\nd\nmaybe {e}",
        );
        check("cd a && b; ! cd c && d", "cd a\nwent {b}\ncd c\nd");
        check(
            "a && B=c; a && B=-c && d; echo && B=-c",
            "a\nB = c\na\nmaybe {B = -c; d}\necho\nB = -c",
        );
        check("cd a && b & c", "(cd a; went {b})\nc");
        check("cd a && f() { b; } && f; c", "cd a\nwent {f() {b}; f}\nc");
        check(
            "[ -d a ] && cd a && b || c; [ d ] && e && F=g && h",
            "[ -d a ]\nmaybe {cd a; went {b}}\nmaybe {c}\n[ d ]\nmaybe {e; F = g; h}",
        );
        check(
            "cd a && cd b && c\nd && cd e && f; if cd g; then h; fi; [[ -d i ]] && cd i",
            "cd a\nwent {cd b; went {c}}\nd\ncd e\nwent {f}\ncd g\nmaybe {went {h}}\nmaybe {cd i}",
        );
        check("! a && time b; time -p c", "a\nb\nc");
    }
}
