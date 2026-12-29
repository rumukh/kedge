//! Code in many languages. `snippets.txt` has it with all spans marked, like `‹keyword:let› a`.
//! Without the marks, it's the code itself.

use sepulkit_highlight::{Kind, Language, Lines, Span, State};

const SNIPPETS: &str = include_str!("snippets.txt");

fn mark(line: &str, spans: &[Span]) -> String {
    let mut marked = String::new();
    let mut at = 0;
    for Span { range, kind } in spans {
        let kind = format!("{kind:?}").to_lowercase();
        marked += &line[at..range.start];
        marked += &format!("‹{kind}:{}›", &line[range.clone()]);
        at = range.end;
    }
    marked + &line[at..]
}

fn unmark(line: &str) -> String {
    let mut parts = line.split('‹');
    let first = parts.next().unwrap_or_default().to_owned();
    let marked = parts.map(|part| {
        let (_, text) = part.split_once(':').expect("a kind");
        text.replacen('›', "", 1)
    });
    first + &marked.collect::<String>()
}

#[test]
fn code_in_many_languages_is_recognized() {
    let mut language = None;
    let mut state = State::default();
    let mut found = String::new();
    for line in SNIPPETS.lines() {
        if let Some(name) = line.strip_prefix("=== ") {
            language = Some(Language::named(name).expect(name));
            state = State::default();
            found += &format!("{line}\n");
            continue;
        }
        let code = unmark(line);
        let mut spans = Vec::new();
        state = language
            .expect("a name comes first")
            .line(&code, state, &mut spans);
        found += &format!("{}\n", mark(&code, &spans));
    }
    for (found, expected) in found.lines().zip(SNIPPETS.lines()) {
        assert_eq!(found, expected);
    }
    assert_eq!(found.lines().count(), SNIPPETS.lines().count());
}

#[test]
fn languages_are_found_by_name_and_by_file() {
    for (name, expected) in [
        ("rust", Some(Language::Rust)),
        ("rust,ignore", Some(Language::Rust)),
        (" {.python .numberLines}", Some(Language::Python)),
        ("TS", Some(Language::TypeScript)),
        ("js title=\"a.js\"", Some(Language::JavaScript)),
        ("language-sh", Some(Language::Bash)),
        ("text", None),
        ("", None),
    ] {
        assert_eq!(Language::named(name), expected, "{name}");
    }
    for (path, expected) in [
        ("src/main.rs", Some(Language::Rust)),
        (r"C:\work\Build.PS1", Some(Language::PowerShell)),
        ("Dockerfile", Some(Language::Docker)),
        ("a/Makefile", Some(Language::Make)),
        ("CMakeLists.txt", Some(Language::CMake)),
        (".env.local", Some(Language::Settings)),
        ("Cargo.lock", Some(Language::Settings)),
        ("notes.txt", None),
        ("LICENSE", None),
    ] {
        assert_eq!(Language::of_file(path), expected, "{path}");
    }
}

#[test]
fn an_edit_only_affects_what_it_changes() {
    let mut text = vec!["let a = 1;", "let b = 2;", "let c = 3;", "let d = 4;"];
    let mut lines = Lines::new(Language::Rust, text.iter().copied());
    assert_eq!(lines.spans(1)[0].kind, Kind::Keyword);

    text[1] = "let b = 5;";
    assert_eq!(lines.change(1..2, 1, |line| text[line]), 1..2);

    // From here to the end, everything is in a comment now.
    text[1] = "/* let b = 5;";
    assert_eq!(lines.change(1..2, 1, |line| text[line]), 1..4);
    assert_eq!(lines.spans(3)[0].kind, Kind::Comment);

    text.insert(3, "*/");
    assert_eq!(lines.change(3..3, 1, |line| text[line]), 3..5);
    assert_eq!(lines.spans(2)[0].kind, Kind::Comment);
    assert_eq!(lines.spans(4)[0].kind, Kind::Keyword);

    text.drain(1..4);
    assert_eq!(lines.change(1..4, 0, |line| text[line]), 1..1);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines.spans(5), []);
}
