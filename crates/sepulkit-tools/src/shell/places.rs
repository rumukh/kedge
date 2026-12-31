//! Where a command is at work, as far as its text says so.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::paths;

/// How many words of a command are worth a look. Each takes a fraction of a millisecond.
const MOST: usize = 50;

/// Everything in a command that can be a path, because it has a slash. Most of it is one, but something
/// like `s/old/new/` is there, too. Relative ones may start in each of these folders.
///
/// This doesn't have to understand the command. So it also finds the files in a script that's in the middle
/// of it, in any language. For a hint, that's good enough.
pub fn named(command: &str, folders: &[&Path]) -> Vec<PathBuf> {
    let ends_word = |char: char| char.is_whitespace() || "\"'`()[]{}<>|;,&=*?".contains(char);
    let mut seen = HashSet::new();
    let words = command.split(ends_word);
    let words = words.filter(|word| word.contains(['/', '\\']) && seen.insert(*word));
    let mut words: Vec<&str> = words.collect();
    // In the middle of a long one, there's mostly the content of a new file.
    if words.len() > MOST {
        words.drain(MOST / 2..words.len() - MOST / 2);
    }
    let mut named = Vec::new();
    for word in words {
        for folder in folders {
            let path = paths::absolute(folder, word);
            // Whoever looks at another computer signs in there.
            if !named.contains(&path) && paths::away_from(folder, &path).is_none() {
                named.push(path);
            }
        }
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_found_in_every_language() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for (command, expected) in [
            ("cargo test -p shop", &[][..]),
            (
                "Get-Content web/a.js; rg x .\\docs",
                &["web/a.js", ".\\docs"],
            ),
            (
                "sed -i 's/old/new/' web/a.js>out/b",
                &["s/old/new/", "web/a.js", "out/b"],
            ),
            (
                "cat \"web/a.js\" web/a.js && ls web/*.css",
                &["web/a.js", "web/"],
            ),
            ("@'\nopen('web/b.js', 'w')\n'@ | python -", &["web/b.js"]),
            ("tool --config=web/c.toml ../x", &["web/c.toml", "../x"]),
        ] {
            let expected: Vec<_> = expected.iter().map(|path| folder.join(path)).collect();
            assert_eq!(named(command, &[folder, folder]), expected, "{command}");
        }

        let (other, home) = (folder.join("other"), std::env::home_dir().unwrap());
        let found = named("cat a/b ~/c", &[folder, &other]);
        assert_eq!(
            found,
            [folder.join("a/b"), other.join("a/b"), home.join("c")]
        );
        let content: String = (0..500).map(|number| format!("<a{number}/>\n")).collect();
        let write = format!("cd web/old\n@'\n{content}{content}'@ | Set-Content web/new.html");
        let found = named(&write, &[folder]);
        assert_eq!(found.len(), MOST);
        let ends = [&found[0], &found[MOST - 1]];
        assert_eq!(
            ends,
            [&folder.join("web/old"), &folder.join("web/new.html")]
        );
        #[cfg(windows)]
        for away in [r"\\sepulkit.invalid\a\b", "//sepulkit.invalid/a/b"] {
            assert_eq!(
                named(&format!("type {away}"), &[folder]),
                [] as [PathBuf; 0]
            );
        }
    }
}
