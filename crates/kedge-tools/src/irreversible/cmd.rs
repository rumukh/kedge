//! Takes command lines for `cmd` apart. In PowerShell, `cmd /c "rd /s /q ..."` is a common way to
//! delete a folder that resists.

use std::mem;

use super::{Command, Piece, Reader, Step, Word};

pub fn parse(script: &str) -> Vec<Step> {
    // `cmd` drops these wherever they are.
    let script = script.replace('\r', "");
    let mut reader = Reader::new(&script);
    let mut steps = Vec::new();
    let mut commands = Vec::new();
    let mut command = Command::default();
    loop {
        reader.eat_while(|char| is_space(char) || ",;=@()".contains(char));
        let Some(next) = reader.peek() else {
            break;
        };
        match next {
            '&' | '|' | '\n' => {
                reader.next();
                commands.extend(taken(&mut command).filter(|command| !is_harmless(command)));
                if next != '|' || reader.eat("|") {
                    steps.extend(taken(&mut commands).map(Step::Pipeline));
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
                let target = word(&mut reader);
                match next {
                    '>' if appends => command.additions.push(target),
                    '>' => command.outputs.push(target),
                    _ => {}
                }
            }
            _ => {
                let mut word = word(&mut reader);
                let text = word.as_text().unwrap_or_default().to_lowercase();
                if reader.starts_with(">") && text.len() == 1 && text != "." {
                    // `2>nul`
                    continue;
                }
                if text == "else" {
                    commands.extend(taken(&mut command).filter(|command| !is_harmless(command)));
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
    commands.extend(taken(&mut command).filter(|command| !is_harmless(command)));
    steps.extend(taken(&mut commands).map(Step::Pipeline));
    steps
}

/// All that Unicode has, except for the end of a line.
fn is_space(char: char) -> bool {
    char.is_whitespace() && char != '\n'
}

/// What has been collected, if there's anything.
fn taken<T: Default + PartialEq>(collected: &mut T) -> Option<T> {
    Some(mem::take(collected)).filter(|taken| *taken != T::default())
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
                let name = reader.eat_while(|char| char.is_alphanumeric() || "_()".contains(char));
                word.pieces.push(if !name.is_empty() && reader.eat("%") {
                    Piece::Variable(format!("env:{}", name.to_lowercase()))
                } else {
                    // The `%i` of a loop.
                    Piece::Unknown(Vec::new())
                });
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
            "cd /d C:\\a b\nrd /s /q x > nul\ndel y | z",
        );
        check("a ^& b > c 2>&1 >> d", "a & b > c >> d");
        check(
            r#"rd /s "%TEMP%\x" %i %ProgramFiles(x86)%\y"#,
            r"rd /s $env:temp\x ? $env:programfiles(x86)\y",
        );
        check("if not exist x (rd /s y) else del z", "rd /s y\ndel z");
        check("if a==b del c", "del c");
        check("for /d %i in (a*) do rd /s %i", "rd /s ?");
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
