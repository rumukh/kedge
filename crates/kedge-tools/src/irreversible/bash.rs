//! Takes bash scripts apart.

use super::{Command, DEEPEST, Piece, Reader, Step, Word};

pub fn parse(script: &str, depth: usize) -> Vec<Step> {
    let mut parser = Parser::new(script, depth);
    parser.steps(End::Script)
}

/// Words that surround commands without being part of them.
const AROUND: [&str; 13] = [
    "if", "then", "else", "elif", "fi", "while", "until", "do", "done", "coproc", "!", "{", "}",
];

/// Commands whose arguments can set variables.
const DECLARING: [&str; 5] = ["export", "declare", "typeset", "local", "readonly"];

struct Parser<'a> {
    reader: Reader<'a>,
    /// If the current line has here documents: where the line ends, and where they end.
    documents: Option<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Script,
    Bracket,
    /// `;;` or `esac`
    Case,
}

fn is_name(char: char) -> bool {
    char.is_ascii_alphanumeric() || char == '_'
}

fn ends_word(char: char) -> bool {
    matches!(
        char,
        ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
    )
}

impl<'a> Parser<'a> {
    fn new(script: &'a str, depth: usize) -> Self {
        let mut reader = Reader::new(script);
        reader.depth = depth;
        Self {
            reader,
            documents: None,
        }
    }

    fn steps(&mut self, end: End) -> Vec<Step> {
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
            if end == End::Case
                && (self.reader.starts_with(";;")
                    || self.reader.starts_with(";&")
                    || self.is_at("esac"))
            {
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
                }
                _ => {
                    let start = self.reader.at;
                    self.pipeline(&mut steps);
                    if self.reader.at == start {
                        self.reader.next();
                    }
                }
            }
        }
        self.reader.depth -= 1;
        steps
    }

    fn pipeline(&mut self, steps: &mut Vec<Step>) {
        let mut commands = Vec::new();
        loop {
            loop {
                if self.eat_word("function") {
                    self.skip_spaces();
                    self.word();
                    self.reader.eat("()");
                } else if self.eat_word("time") {
                    self.skip_spaces();
                    self.eat_word("-p");
                } else if !AROUND.iter().any(|word| self.eat_word(word)) {
                    break;
                }
                self.skip_lines();
            }
            if self.is_at("esac") {
                break;
            } else if self.is_at("for") || self.is_at("select") {
                self.each(steps);
                self.skip_spaces();
                if self.is_at("do") {
                    continue;
                }
            } else if self.eat_word("case") {
                self.case(steps);
            } else if self.eat_word("[[") {
                self.reader.eat_until("]]");
            } else if self.reader.eat("((") {
                self.reader.eat_until("))");
            } else if self.reader.eat("(") {
                let inner = self.steps(End::Bracket);
                steps.push(Step::Scope(inner));
            }
            // What follows a structure can only be redirections.
            self.command(&mut commands, steps);
            if self.reader.starts_with("||") || !self.reader.eat("|") {
                break;
            }
            self.reader.eat("&");
            self.skip_lines();
        }
        if !commands.is_empty() {
            steps.push(Step::Pipeline(commands));
        }
    }

    /// `for name in words`. What follows is like any other command.
    fn each(&mut self, steps: &mut Vec<Step>) {
        self.reader.eat_while(is_name);
        self.skip_spaces();
        if self.reader.eat("((") {
            self.reader.eat_until("))");
            return;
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
            words.push(unknown());
        }
        steps.push(Step::Assign(name, words));
    }

    fn case(&mut self, steps: &mut Vec<Step>) {
        self.skip_spaces();
        let subject = self.word();
        if subject.as_text().is_none() {
            // There may be commands in it.
            steps.push(Step::Assign(String::new(), vec![subject]));
        }
        self.skip_lines();
        self.eat_word("in");
        loop {
            self.skip_lines();
            if self.reader.peek().is_none() || self.eat_word("esac") {
                return;
            }
            // The patterns, up to a bracket that has no counterpart.
            self.reader.eat("(");
            loop {
                self.skip_lines();
                match self.reader.peek() {
                    None => return,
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
            steps.extend(self.steps(End::Case));
            let _ = self.reader.eat(";;&") || self.reader.eat(";;") || self.reader.eat(";&");
        }
    }

    /// A program with its arguments, or only assignments or redirections.
    fn command(&mut self, commands: &mut Vec<Command>, steps: &mut Vec<Step>) {
        let mut command = Command::default();
        let mut assigned = Vec::new();
        loop {
            self.skip_spaces();
            let rest = self.reader.rest();
            let Some(next) = self.reader.peek() else {
                break;
            };
            let digits = rest.len()
                - rest
                    .trim_start_matches(|char: char| char.is_ascii_digit())
                    .len();
            if rest[digits..].starts_with(['<', '>']) || rest.starts_with("&>") {
                self.reader.at += digits;
                self.redirection(&mut command);
            } else if next == '#' {
                self.reader.eat_while(|char| char != '\n');
            } else if next == '(' {
                if command.words.len() == 1 {
                    // `name() {`: from here on it's as if there were no function.
                    self.reader.eat_until(")");
                    return;
                }
                // `local a=(...)`
                let last = command.words.last().and_then(Word::as_text);
                match last.and_then(|text| text.strip_suffix('=')) {
                    Some(name) => {
                        let name = name.trim_end_matches('+').to_owned();
                        assigned.push(self.assign(name, false));
                    }
                    None => {
                        self.reader.next();
                    }
                }
            } else if ends_word(next) {
                break;
            } else if command.words.is_empty()
                && let Some((name, keeps)) = self.assignment()
            {
                assigned.push(self.assign(name, keeps));
            } else {
                command.words.push(self.word());
            }
        }
        let declares = command.words.first().and_then(Word::as_text);
        if declares.is_some_and(|name| DECLARING.contains(&name)) {
            steps.extend(command.words[1..].iter().filter_map(split_assignment));
            steps.extend(assigned);
        } else if command.words.is_empty() {
            steps.extend(assigned);
        }
        if command != Command::default() {
            commands.push(command);
        }
    }

    /// If an assignment comes next, skips it up to the value. Returns the name, and whether the
    /// variable also keeps what it had before.
    fn assignment(&mut self) -> Option<(String, bool)> {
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
        Some((name.into(), is_element || added.is_some()))
    }

    fn assign(&mut self, name: String, keeps: bool) -> Step {
        let mut words = Vec::new();
        if keeps {
            words.push(Word {
                pieces: vec![Piece::Variable(name.clone())],
                is_quoted: false,
            });
        }
        if !self.reader.eat("(") {
            // `a+=b` makes one text of both.
            let mut word = words.pop().unwrap_or_default();
            word.pieces.extend(self.word().pieces);
            word.is_quoted = true;
            return Step::Assign(name, vec![word]);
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
                Some(_) => words.push(self.word()),
            }
        }
        Step::Assign(name, words)
    }

    /// Starts at `<`, `>` or `&>`.
    fn redirection(&mut self, command: &mut Command) {
        if self.reader.eat("<<<") {
            self.skip_spaces();
            command.input = Some(self.word());
        } else if self.reader.eat("<<-") {
            command.input = Some(self.document(true));
        } else if self.reader.eat("<<") {
            command.input = Some(self.document(false));
        } else if self.reader.eat("<(") || self.reader.eat(">(") {
            command.blocks.push(self.steps(End::Bracket));
            command.words.push(unknown());
        } else if self.reader.eat("<>") || self.reader.eat("<&") || self.reader.eat("<") {
            self.skip_spaces();
            self.word();
        } else {
            self.reader.eat("&");
            self.reader.eat(">");
            let appends = self.reader.eat(">");
            self.reader.eat("|");
            let may_be_number = self.reader.eat("&");
            self.skip_spaces();
            let target = self.word();
            // `>&2` and `>&-` aren't files.
            let is_number = may_be_number
                && target.as_text().is_some_and(|text| {
                    text.chars().all(|char| char.is_ascii_digit()) || text == "-"
                });
            if !is_number {
                let list = if appends {
                    &mut command.additions
                } else {
                    &mut command.outputs
                };
                list.push(target);
            }
        }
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
        let mut resume = text.len();
        for line in text[start..].split_inclusive('\n') {
            let content = line.trim_end_matches(['\n', '\r']);
            let content = if has_tabs {
                content.trim_start_matches('\t')
            } else {
                content
            };
            if content == end {
                resume = at + line.len();
                break;
            }
            at += line.len();
        }
        self.documents = Some((line_end, resume));
        let content = &text[start..at];
        if is_literal {
            return Word::text(content);
        }
        let mut parser = Parser::new(content, self.reader.depth);
        let mut word = Word {
            is_quoted: true,
            ..Word::default()
        };
        while parser.reader.peek().is_some() {
            parser.quoted(&mut word, None);
        }
        word
    }

    fn word(&mut self) -> Word {
        let mut word = Word::default();
        if self.reader.peek() == Some('~') {
            let after = self.reader.rest()[1..].chars().next();
            if after.is_none_or(|after| after == '/' || ends_word(after)) {
                self.reader.next();
                word.pieces.push(Piece::Variable("HOME".into()));
            }
        }
        while let Some(next) = self.reader.peek() {
            match next {
                next if ends_word(next) => break,
                '$' | '`' => self.expansion(&mut word, false),
                _ => {
                    self.reader.next();
                    self.quotable(next, &mut word);
                }
            }
        }
        word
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
        let piece = if self.reader.eat("((") {
            self.reader.eat_until("))");
            Piece::Unknown(Vec::new())
        } else if self.reader.eat("(") {
            Piece::Output(self.steps(End::Bracket))
        } else if self.reader.eat("{") {
            self.braces()
        } else if !is_quoted && self.reader.eat("'") {
            word.is_quoted = true;
            Piece::Text(unescape(self.escaped()))
        } else if self
            .reader
            .peek()
            .is_some_and(|next| next.is_ascii_alphabetic() || next == '_')
        {
            Piece::Variable(self.reader.eat_while(is_name).into())
        } else if self
            .reader
            .peek()
            .is_some_and(|next| next.is_ascii_digit() || "@*#?$!-".contains(next))
        {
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
        let name = self.reader.eat_while(is_name).to_owned();
        if name.is_empty() {
            self.word_in_braces();
            return Piece::Unknown(Vec::new());
        }
        if self.reader.eat("[") {
            self.reader.eat_until("]");
        }
        let start = self.reader.rest();
        let has_default = [":-", "-", ":=", "="]
            .iter()
            .any(|sign| self.reader.eat(sign));
        let rest = self.word_in_braces();
        if has_default {
            return Piece::Default(name, rest);
        }
        // `${x%/}` cuts something off at the end. That's still about the same place.
        if start.starts_with(['}', '%']) {
            Piece::Variable(name)
        } else if start.starts_with([':', '?']) && !start.starts_with(":+") {
            // `${x:?}` stops the script if it's empty.
            Piece::Default(name, unknown())
        } else {
            Piece::Unknown(Vec::new())
        }
    }

    fn word_in_braces(&mut self) -> Word {
        let mut word = Word::default();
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
            self.reader
                .eat_while(|char| matches!(char, ' ' | '\t' | '\r'));
            if !self.reader.eat("\\\n") && !self.reader.eat("\\\r\n") {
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
        self.reader
            .rest()
            .strip_prefix(word)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(ends_word))
    }

    fn eat_word(&mut self, word: &str) -> bool {
        self.is_at(word) && self.reader.eat(word)
    }
}

fn unknown() -> Word {
    Word {
        pieces: vec![Piece::Unknown(Vec::new())],
        is_quoted: true,
    }
}

/// Takes `name=value` apart, where it's an argument.
fn split_assignment(word: &Word) -> Option<Step> {
    let [Piece::Text(first), rest @ ..] = &*word.pieces else {
        return None;
    };
    let (name, value) = first.split_once('=')?;
    if !name.chars().all(is_name) {
        return None;
    }
    let mut pieces = vec![Piece::Text(value.into())];
    pieces.extend_from_slice(rest);
    let value = Word {
        pieces,
        is_quoted: true,
    };
    Some(Step::Assign(name.into(), vec![value]))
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
        check("a; b && c || d & e\nf", "a\nb\nc\nd\ne\nf");
        check("a | b |& c 2>&1 | d", "a | b | c | d");
        check("a \\\n  b # c; d\ne", "a b\ne");
        check("(cd x; rm y) && z", "(cd x; rm y)\nz");
        check("", "");
        check(")(;;&|", "()");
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
    }

    #[test]
    fn expansions_are_recognised() {
        check(
            r#"rm "$A/b" ${B} ${C:-x y} ${D%/} ${E/a/b} ${F:?no} $1 $((1 + 2)) ~ ~/x ~user a~"#,
            "rm $A/b $B $C:x y $D ? $F:? ? ? $HOME $HOME/x ~user a~",
        );
        check(r#"a "$(b "$(c)")" `d \`e\``"#, "a $(b $(c)) $(d $(e))");
        check(
            "A=1 B=\"$A\"; export C=$B D; A=x cmd",
            "A = 1\nB = $A\nC = $B\nexport C=$B D\ncmd",
        );
        check(
            "A=(x 'y z' $B)\nA+=(w); B[1]=2",
            "A = x y z $B\nA = $A w\nB = $B2",
        );
        check("A=a; A+=\"b\"$C; D[1=2", "A = a\nA = $Ab$C\nD[1=2");
        check(
            "local -a A=(\n  x # y\n  'z z'\n) B=c\nd",
            "A = ''\nB = c\nA = x z z\nlocal -a A= B=c\nd",
        );
    }

    #[test]
    fn redirections_arent_arguments() {
        check(
            "a > b 2>&1 >> c 2> d < e &> f >&2 >| g",
            "a > b > d > f > g >> c",
        );
        check("> a", "> a");
        check("a <(b c) x", "a ? x {b c}");
        check("{ a; } > b", "a\n> b");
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
        check("a <<EOF\nnever ends", "a < never ends");
    }

    #[test]
    fn structures_are_transparent() {
        check(
            "if [ -d x ]; then a; elif b; then c; else d; fi",
            "[ -d x ]\na\nb\nc\nd",
        );
        check(
            "for x in a \"$B\" c*; do rm $x; done > y",
            "x = a $B c*\nrm $x\n> y",
        );
        check("for ((i=0; i<3; i++)); do a; done", "a");
        check(
            "find . | while read -r f; do rm \"$f\"; done",
            "find . | read -r f\nrm $f",
        );
        check("case $x in a|b) c;; (*) d ;; esac; e", " = $x\nc\nd\ne");
        check("case x in\n(a) case y in b) c;; esac;;\nesac", "c");
        check("case x in\na) if b; then c\nfi\nesac\nd", "b\nc\nd");
        check(
            "for x\ndo rm $x; done; for y do a; done",
            "x = ?\nrm $x\ny = ?\na",
        );
        check("f() { a; }\nfunction g { b; }; f", "a\nb\nf");
        check("[[ $a > b && ( c ) ]] && d", "d");
        check("! a && time b; time -p c", "a\nb\nc");
    }
}
