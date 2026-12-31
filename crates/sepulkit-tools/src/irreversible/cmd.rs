//! Takes command lines for `cmd` apart. In PowerShell, `cmd /c "rd /s /q ..."` is a common way to
//! delete a folder that resists.

use std::mem;

use super::{Command, DEEPEST, Open, Piece, Reader, SOME, Step, Word, close};

pub fn parse(script: &str) -> Vec<Step> {
    // `cmd` drops these wherever they are.
    let script = script.replace('\r', "");
    let mut reader = Reader::new(&script);
    let mut steps = steps(&mut reader, false);
    reader.admit(&mut steps);
    steps
}

/// Up to the end of the line, or of the whole script.
fn steps(reader: &mut Reader, is_line: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    reader.depth += 1;
    if reader.depth > DEEPEST {
        reader.give_up();
    }
    let mut commands = Vec::new();
    let mut command = Command::default();
    // What only runs if there was a folder: `cd a && b`
    let mut open: Vec<Open> = Vec::new();
    loop {
        reader.eat_while(|char| is_space(char) || ",;=@()".contains(char));
        let Some(next) = reader.peek().filter(|next| !is_line || *next != '\n') else {
            break;
        };
        match next {
            '&' | '|' | '\n' => {
                reader.next();
                commands.extend(finished(&mut command));
                if next != '|' || reader.eat("|") {
                    steps.extend(taken(&mut commands).map(Step::Pipeline));
                }
                let is_next = next == '&' && reader.eat("&");
                if is_next && steps.last().is_some_and(Step::goes) {
                    open.push((steps.len(), Step::Went));
                } else if !is_next && commands.is_empty() {
                    close(&mut open, &mut steps);
                }
            }
            '<' | '>' => {
                reader.next();
                let appends = reader.eat(">");
                if reader.eat("&") {
                    reader.next();
                    continue;
                }
                reader.eat_while(is_space);
                let target = word(reader);
                match next {
                    '>' if appends => command.additions.push(target),
                    '>' => command.outputs.push(target),
                    _ => {}
                }
            }
            _ => {
                let mut word = word(reader);
                let text = word.as_text().unwrap_or_default().to_lowercase();
                if command.words.is_empty() && next != '"' {
                    if text == "call" {
                        continue;
                    }
                    if text == "for"
                        && let Some((name, items)) = each(reader)
                    {
                        steps.push(Step::For(name, items, self::steps(reader, true)));
                        continue;
                    }
                }
                if reader.starts_with(">") && text.len() == 1 && text != "." {
                    // `2>nul`
                    continue;
                }
                if text == "else" {
                    commands.extend(finished(&mut command));
                    steps.extend(taken(&mut commands).map(Step::Pipeline));
                    continue;
                }
                if command.words.is_empty() && next != '"' {
                    command.words.extend(split_name(&mut word));
                }
                command.words.push(word);
                if text == "do" || is_condition(&command.words) {
                    // What comes next is a command of its own.
                    command.words.clear();
                }
            }
        }
    }
    commands.extend(finished(&mut command));
    steps.extend(taken(&mut commands).map(Step::Pipeline));
    close(&mut open, &mut steps);
    reader.depth -= 1;
    steps
}

/// `/d %a in (b c) do`, after the `for`. Returns the name of the variable and what it goes through,
/// or `None` if it's something else.
fn each(reader: &mut Reader) -> Option<(String, Vec<Word>)> {
    let start = reader.at;
    let mut folder = None;
    let mut is_output = false;
    let mut is_deep = false;
    let name = loop {
        reader.eat_while(is_space);
        let before = reader.at;
        let text = reader.eat_while(|char| !is_space(char) && !"\n&|()\"".contains(char));
        match &*text.to_lowercase() {
            "in" => break None,
            "/d" | "/l" => {}
            "/r" => is_deep = true,
            "/f" => is_output = true,
            _ if text.starts_with('%') => {
                break text.trim_start_matches('%').chars().next();
            }
            "" if is_output && reader.eat("\"") => drop(reader.eat_until("\"")),
            "" if !is_deep || !reader.starts_with("\"") => break None,
            _ => {
                reader.at = before;
                folder = Some(word(reader));
            }
        }
        if reader.at == before {
            break None;
        }
    };
    let Some(name) = name.filter(|_| {
        reader.eat_while(is_space);
        reader.eat("in") || reader.eat("IN")
    }) else {
        reader.at = start;
        return None;
    };
    let mut items = Vec::new();
    loop {
        reader.eat_while(|char| is_space(char) || ",;=(".contains(char));
        let start = reader.at;
        match reader.peek() {
            None | Some('\n') => break,
            Some(')') => {
                reader.next();
                break;
            }
            _ => items.push(word(reader)),
        }
        if reader.at == start {
            reader.next();
        }
    }
    if is_output {
        // Only running it would tell.
        items.clear();
    }
    if is_deep {
        // Somewhere in that folder.
        for item in &mut items {
            let folder = folder.clone().unwrap_or_else(|| Word::text("."));
            let within = [Piece::Text(format!("/{SOME}/"))];
            let pieces = folder.pieces.into_iter().chain(within);
            item.pieces.splice(0..0, pieces);
        }
    }
    Some((format!("%{name}"), items))
}

/// All that Unicode has, except for the end of a line.
fn is_space(char: char) -> bool {
    char.is_whitespace() && char != '\n'
}

/// What has been collected, if there's anything.
fn taken<T: Default + PartialEq>(collected: &mut T) -> Option<T> {
    Some(mem::take(collected)).filter(|taken| *taken != T::default())
}

/// The same for a command, but the way in which PowerShell would write it.
fn finished(command: &mut Command) -> Option<Command> {
    let mut command = taken(command).filter(|command| !is_harmless(command))?;
    let program = command.words.first().and_then(Word::as_text);
    let program = program.unwrap_or_default().to_lowercase();
    // `/y` and `/-y`
    let is_switch = |word: &Word| {
        let text = word.as_text().unwrap_or_default();
        text.starts_with('/') && text.trim_start_matches(['/', '-']).len() == 1
    };
    if ["copy", "move", "ren", "rename"].contains(&&*program) {
        command.words.retain(|word| !is_switch(word));
    }
    if ["cd", "chdir"].contains(&&*program) {
        // It takes a name with spaces in it without quotes.
        let switches = command.words.iter().skip(1).take_while(|it| is_switch(it));
        let mut names = command.words.split_off(1 + switches.count()).into_iter();
        if let Some(mut name) = names.next() {
            for more in names {
                name.push(' ');
                name.pieces.extend(more.pieces);
            }
            command.words.push(name);
        }
    }
    Some(command)
}

/// Takes the name of a program off, if something follows it without a space: `rd/s/q x`. Those that
/// are a part of `cmd` don't even need a slash: `cd..`.
fn split_name(word: &mut Word) -> Option<Word> {
    const OWN: [&str; 19] = [
        "call", "cd", "chdir", "copy", "del", "dir", "echo", "erase", "md", "mkdir", "mklink",
        "move", "pushd", "rd", "ren", "rename", "rmdir", "start", "type",
    ];
    let Some(Piece::Text(text)) = word.pieces.first_mut() else {
        return None;
    };
    let end = text.find(|char: char| !char.is_alphanumeric())?;
    let is_own = OWN.contains(&&*text[..end].to_lowercase());
    let end = if is_own && text[end..].starts_with(['.', '\\', ':', '[', '+']) {
        end
    } else {
        text.find('/')?
    };
    let rest = text.split_off(end);
    let name = mem::replace(text, rest);
    (!name.is_empty()).then(|| Word::text(name))
}

/// Without `/s`, `rd` only deletes empty folders and links.
fn is_harmless(command: &Command) -> bool {
    let mut words = command
        .words
        .iter()
        .map(|word| word.as_text().unwrap_or_default().to_lowercase());
    let program = words.next().unwrap_or_default();
    // Switches don't need spaces: `/s/q`.
    let is_deep = |word: String| word.starts_with('/') && word.split('/').any(|it| it == "s");
    ["rd", "rmdir"].contains(&&*program) && !words.any(is_deep)
}

/// Whether this is all of `if exist x`, `if not a==b` or something like it.
fn is_condition(words: &[Word]) -> bool {
    if words.len() > 5 {
        return false;
    }
    let mut words = words
        .iter()
        .map(|word| word.as_text().unwrap_or_default().to_lowercase());
    words.next().as_deref() == Some("if")
        && words.filter(|word| word != "not" && word != "/i").count() == 2
}

fn word(reader: &mut Reader) -> Word {
    let mut word = Word {
        is_quoted: true,
        ..Word::default()
    };
    let mut in_quotes = false;
    while let Some(next) = reader.peek() {
        if !in_quotes && (is_space(next) || "\n,;=&|<>()".contains(next)) {
            break;
        }
        reader.next();
        match next {
            '"' => in_quotes = !in_quotes,
            '^' if !in_quotes => {
                if let Some(next) = reader.next() {
                    word.push(next);
                }
            }
            '%' => {
                // `%%i` in a file is `%i` anywhere else.
                reader.eat("%");
                let start = reader.at;
                let name = reader.eat_while(|char| char.is_alphanumeric() || "_()".contains(char));
                if !name.is_empty() && reader.eat("%") {
                    let name = format!("env:{}", name.to_lowercase());
                    word.pieces.push(Piece::Variable(name));
                    continue;
                }
                // The `%i` of a loop, or `%~nxi`.
                reader.at = start;
                let is_changed = reader.eat("~");
                let name = match is_changed {
                    true => reader.eat_while(char::is_alphanumeric).chars().last(),
                    false => reader.next(),
                };
                word.pieces
                    .extend(name.map(|name| Piece::Variable(format!("%{name}"))));
            }
            _ => word.push(next),
        }
    }
    word
}

#[cfg(test)]
mod tests {
    use super::{super::show, *};

    #[track_caller]
    fn check(script: &str, expected: &str) {
        assert_eq!(show(&parse(script)), expected, "{script}");
    }

    #[test]
    fn commands_are_told_apart() {
        check(
            r#"cd /d "C:\a b" && rd /s /q x 2>nul & del y | z"#,
            "cd /d C:\\a b\nwent {rd /s /q x > nul}\ndel y | z",
        );
        check("a ^& b > c 2>&1 >> d", "a & b > c >> d");
        check(
            r#"rd /s "%TEMP%\x" %i %ProgramFiles(x86)%\y"#,
            r"rd /s $env:temp\x $%i $env:programfiles(x86)\y",
        );
        check("if not exist x (rd /s y) else del z", "rd /s y\ndel z");
        check("if a==b del c", "del c");
        check("for /d %i in (a*) do rd /s %i", "for %i = a* {rd /s $%i}");
        check(
            "for %%i in (a,\"b c\") do @del %%~fi & e\nf",
            "for %i = a b c {del $%i; e}\nf",
        );
        check(
            "for /r \"%TEMP%\" %f in (*.x) do (del %f) & for /f \"a b\" %g in ('c d') do e %g",
            "for %f = $env:temp/\0*/*.x {del $%f; for %g =  {e $%g}}",
        );
        check("for a b & for", "for a b\nfor");
        check("call rd /s a & call b.cmd c", "rd /s a\nb.cmd c");
        check("rd a & b", "b");
        check("rd /q/s a & rd /q b", "rd /q/s a");
        check("d\rel a\u{a0}b\u{b}c\r\ne", "del a b c\ne");
        check(
            r"rd/s/q a & cd.. & del..\b\* & c.exe/d & e\f g & if 1==1 rd/s h",
            "rd /s/q a\ncd ..\ndel ..\\b\\*\nc.exe /d\ne\\f g\nrd /s h",
        );
        check("", "");
    }
}
