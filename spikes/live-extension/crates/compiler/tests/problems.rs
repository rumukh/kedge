//! The official TypeScript 7.1.2 compiler decides what's wrong with each case. See `expected.ps1`.

use std::path::{Path, PathBuf};

fn extensions() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions")
}

fn sources(folder: &str) -> Vec<(String, String)> {
    let mut sources: Vec<_> = std::fs::read_dir(extensions().join(folder))
        .expect("read the folder")
        .map(|entry| entry.expect("read an entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "ts"))
        .map(|path| {
            let name = path
                .file_name()
                .expect("a file")
                .to_string_lossy()
                .into_owned();
            (name, std::fs::read_to_string(path).expect("read the file"))
        })
        .collect();
    sources.sort();
    sources
}

#[test]
fn type_errors_match_the_official_compiler() {
    let expected = std::fs::read_to_string(extensions().join("type-errors/expected.txt"))
        .expect("read what the official compiler found");
    let mut found = String::new();
    for (name, source) in sources("type-errors") {
        for problem in spike_compiler::check(&source, false).problems {
            let spike_compiler::Problem {
                line,
                column,
                code,
                message,
            } = problem;
            found += &format!("{name} {line}:{column} TS{code}\n");
            println!("{name} {line}:{column} TS{code}: {message}");
        }
    }
    assert_eq!(found, expected);
}

#[test]
fn correct_extensions_pass() {
    for (name, source) in sources("good") {
        let checked = spike_compiler::check(&source, false);
        assert!(
            checked.problems.is_empty(),
            "{name}: {:?}",
            checked.problems
        );
        spike_compiler::transpile(&source)
            .unwrap_or_else(|problems| panic!("{name}: {problems:?}"));
    }
}
