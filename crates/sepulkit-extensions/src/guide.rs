//! Everything that an agent needs to write a good extension at the first try. It only gets this when
//! it asks for it, so it costs nothing in all other sessions.
//!
//! Whoever says what they want to write only gets the parts for that. In `guide.md` and
//! `sepulkit.d.ts`, a line such as `//# tool panel` says who needs what follows, until the next one:
//!
//! - `//#` is for everybody.
//! - `//# just tool` is for whoever only wants to write tools.
//! - `//# whole` is only in the whole guide.

use std::path::{Path, PathBuf};

use crate::TYPES;

const GUIDE: &str = include_str!("../api/guide.md");

/// What somebody can want to write.
pub const KINDS: [&str; 5] = ["tool", "panel", "theme", "hook", "mcp"];

/// Somebody can ask for these by name. The others are only in the parts that need them.
const NAMED: usize = 5;

const EXAMPLES: [(&str, &str); 8] = [
    ("todo", include_str!("../api/examples/todo.ts")),
    ("dots", include_str!("../api/examples/dots.ts")),
    ("checks", include_str!("../api/examples/checks.ts")),
    ("night", include_str!("../api/examples/night.ts")),
    ("repl", include_str!("../api/examples/repl.ts")),
    ("decisions", include_str!("../api/examples/decisions.ts")),
    ("dusk", include_str!("../api/examples/dusk.ts")),
    ("docs", include_str!("../api/examples/docs.ts")),
];

/// Where the files of extensions go that an agent works on. They live as long as the session.
pub fn folder(scratch: &Path) -> PathBuf {
    scratch.join("extensions")
}

/// The parts for these kinds, or the whole guide without any. `also` is another example that somebody
/// has asked for.
pub fn text(scratch: &Path, kinds: &[&str], also: &str) -> String {
    let mut names = examples_for(kinds);
    if !also.is_empty() && !names.contains(&also) {
        names.push(also);
    }
    let first = names.first().copied().unwrap_or("todo");
    let file = folder(scratch).join(format!("{first}.ts"));
    let guide = parts(GUIDE, kinds);
    let guide = guide.replace("{folder}", &file.display().to_string());
    let guide = guide.replace("{part}", &others(kinds));
    let examples = names.iter().filter_map(|name| {
        let example = example(name)?;
        let example = example.trim_end();
        Some(format!(
            "\n\n## An example: {name}\n\n```ts\n{example}\n```"
        ))
    });
    // What comes last has the most weight. Some models would think for minutes now, because the user has
    // chosen that for other tasks, and because the examples look as if everything had to be right at once.
    format!(
        "{}\n\n## The types\n\n```ts\n{}\n```{}\n\nNow write the smallest version that does what the user has asked for \
         straight into the file, and publish it. Don't think it through first.",
        guide.trim_end(),
        parts(TYPES, kinds).trim_end(),
        examples.collect::<String>()
    )
}

/// Leaves out what these kinds don't need. Where that was, there's only one empty line.
fn parts(text: &str, kinds: &[&str]) -> String {
    let mut is_needed = true;
    let mut parts = String::with_capacity(text.len());
    for line in text.lines() {
        if let Some(who) = who_needs(line) {
            is_needed = match who.strip_prefix("just ") {
                Some(only) => kinds == [only],
                None if who.is_empty() || kinds.is_empty() => true,
                None => who.split(' ').any(|kind| kinds.contains(&kind)),
            };
        } else if is_needed && !(line.is_empty() && parts.ends_with("\n\n")) {
            parts.push_str(line);
            parts.push('\n');
        }
    }
    parts
}

/// Who needs what comes after this line, if it says that.
fn who_needs(line: &str) -> Option<&str> {
    let line = line.trim();
    let markdown = || line.strip_prefix("<!--#")?.strip_suffix("-->");
    line.strip_prefix("//#").or_else(markdown).map(str::trim)
}

/// Says what else there is.
fn others(kinds: &[&str]) -> String {
    let quoted = |kind: &&str| format!("`{kind}`");
    let others = KINDS.iter().filter(|kind| !kinds.contains(kind));
    let others: Vec<_> = others.map(quoted).collect();
    if kinds.is_empty() || others.is_empty() {
        return String::new();
    }
    let kinds: Vec<_> = kinds.iter().map(quoted).collect();
    format!(
        " This is only what you need for {}. If you need more, `for` can also be {}.",
        kinds.join(" and "),
        others.join(", ")
    )
}

fn examples_for(kinds: &[&str]) -> Vec<&'static str> {
    let wants = |kind| kinds.contains(&kind);
    let mut names = match (wants("tool"), wants("panel")) {
        (true, false) => vec!["decisions"],
        (false, true) => vec!["dots"],
        (false, false) if !kinds.is_empty() => Vec::new(),
        _ => vec!["todo", "dots"],
    };
    match (wants("theme"), wants("hook")) {
        // This one has a theme, too.
        (_, true) => names.push("night"),
        (true, false) => names.push("dusk"),
        (false, false) => {}
    }
    if wants("mcp") {
        names.push("docs");
    }
    names
}

pub fn example(name: &str) -> Option<String> {
    let (_, example) = EXAMPLES.iter().find(|(known, _)| *known == name)?;
    Some(example.replace("\r\n", "\n"))
}

/// Those that somebody can ask for by name.
pub fn examples() -> Vec<&'static str> {
    EXAMPLES[..NAMED].iter().map(|(name, _)| *name).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The names that a text declares.
    fn declared(types: &str) -> BTreeSet<&str> {
        let lines = types.lines().map(str::trim_start);
        let names = lines.filter_map(|line| {
            let line = line.strip_prefix("export ")?;
            let kinds = ["function ", "interface ", "type "];
            kinds.into_iter().find_map(|kind| line.strip_prefix(kind))
        });
        let is_name = |letter: char| letter.is_alphanumeric();
        names
            .map(|name| &name[..name.find(|letter| !is_name(letter)).unwrap_or(name.len())])
            .collect()
    }

    fn words(code: &str) -> BTreeSet<&str> {
        code.split(|letter: char| !letter.is_alphanumeric())
            .collect()
    }

    /// An agent that has only this part can't know anything else.
    #[test]
    fn a_part_says_what_it_uses() {
        let whole = parts(TYPES, &[]);
        // These help the compiler. Nobody has to know them to write something.
        let (_, inner) = whole.split_once("// --- How the types above").unwrap();
        let inner = declared(inner);
        for chosen in 1..1 << KINDS.len() {
            let kinds = KINDS.iter().enumerate();
            let kinds = kinds.filter(|(place, _)| chosen & (1 << place) != 0);
            let kinds: Vec<&str> = kinds.map(|(_, kind)| *kind).collect();
            let types = parts(TYPES, &kinds);
            let known = declared(&types);

            // Comments may name something from another part. And only a type begins with a capital letter,
            // while `text` can also be a field.
            let code = types.split("/**").map(|part| match part.split_once("*/") {
                Some((_, code)) => code,
                None => part,
            });
            let code: String = code.collect();
            let is_type = |name: &&str| name.starts_with(char::is_uppercase);
            let used = words(&code).into_iter().filter(is_type);
            let all = declared(&whole);
            let used = used.filter(|name| all.contains(name) && !inner.contains(name));
            let missing: Vec<_> = used.filter(|name| !known.contains(name)).collect();
            assert!(missing.is_empty(), "{kinds:?} doesn't have {missing:?}");

            let names = examples_for(&kinds);
            assert!(!names.is_empty(), "{kinds:?}");
            for name in names {
                let example = example(name).unwrap();
                let (_, imports) = example.split_once("import {").unwrap();
                let imports = words(imports.split_once('}').unwrap().0);
                let is_there =
                    |import: &&str| ["", "type"].contains(import) || known.contains(import);
                let missing: Vec<_> = imports.into_iter().filter(|it| !is_there(it)).collect();
                assert!(
                    missing.is_empty(),
                    "{kinds:?} doesn't have {missing:?} for {name}"
                );
            }
        }
    }

    #[test]
    fn nobody_sees_the_marks() {
        let kinds: [&[&str]; 5] = [&[], &["theme"], &["mcp"], &["tool"], &["panel", "hook"]];
        for kinds in kinds {
            let text = text(Path::new("here"), kinds, "");
            let marks = ["//#", "<!--", "{part}", "{folder}", "\n\n\n"];
            let left = marks.iter().filter(|mark| text.contains(*mark));
            assert_eq!(left.collect::<Vec<_>>(), Vec::<&&str>::new(), "{kinds:?}");
        }
    }

    #[test]
    fn who_wants_one_thing_gets_little_else() {
        let text = |kinds: &[&str], also: &str| text(Path::new("here"), kinds, also);
        let (whole, tool, theme) = (text(&[], ""), text(&["tool"], ""), text(&["theme"], ""));
        assert!(theme.len() * 8 < whole.len(), "{}", theme.len());
        assert!(tool.len() * 2 < whole.len(), "{}", tool.len());
        assert!(tool.contains("`for` can also be `panel`, `theme`, `hook`, `mcp`."));
        let server = text(&["mcp"], "");
        assert!(server.len() * 8 < whole.len(), "{}", server.len());
        assert!(!whole.contains("`for` can also be"));
        assert!(!tool.contains("panels?:") && tool.contains("tools?:"));
        // Models ask for an example together with the part, even if it's in there.
        assert_eq!(text(&["panel"], "dots"), text(&["panel"], ""));
        assert!(text(&["panel"], "todo").contains("## An example: todo"));
    }
}
