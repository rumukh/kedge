//! What authors get wrong, and what they hear about it.
//!
//! Microsoft's compiler decides what's wrong with a file, see `tests/mistakes/expected.txt`. To
//! compare that with the compiler again, install it with `npm ci --prefix tests/typescript`. With
//! `SEPULKIT_UPDATE=1`, the tests then write down what it says.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use sepulkit_builder::build;
use sepulkit_extension_messages::Problem;

fn here(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// The TypeScript files in a folder.
fn sources(folder: &str) -> Vec<PathBuf> {
    let files = fs::read_dir(here(folder)).unwrap();
    let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
    files.retain(|file| file.extension().is_some_and(|ending| ending == "ts"));
    files.sort();
    files
}

fn name(file: &Path) -> &str {
    file.file_name().unwrap().to_str().unwrap()
}

fn problems(file: &Path) -> Vec<Problem> {
    build(&fs::read_to_string(file).unwrap()).problems
}

/// In the way that Microsoft's compiler writes them.
fn as_text(name: &str, problems: &[Problem]) -> String {
    let write = |it: &Problem| {
        let Problem {
            line,
            column,
            code,
            message,
            ..
        } = it;
        format!("{name}({line},{column}): error TS{code}: {message}\n")
    };
    problems.iter().map(write).collect()
}

fn expected() -> String {
    let text = fs::read_to_string(here("tests/mistakes/expected.txt")).unwrap_or_default();
    text.replace("\r\n", "\n")
}

#[test]
fn it_finds_the_same_as_microsofts_compiler() {
    let found: String = sources("tests/mistakes")
        .iter()
        .map(|file| as_text(name(file), &problems(file)))
        .collect();
    assert_eq!(found, expected());
}

/// Microsoft's compiler, if it's installed.
fn tsc() -> Option<PathBuf> {
    let systems = fs::read_dir(here("tests/typescript/node_modules/@typescript")).ok()?;
    let mut systems = systems.map(|system| system.unwrap().path());
    let program = format!("lib/tsc{}", env::consts::EXE_SUFFIX);
    systems.find_map(|system| Some(system.join(&program)).filter(|program| program.exists()))
}

#[test]
fn the_expected_problems_are_those_of_microsofts_compiler() {
    let Some(tsc) = tsc() else {
        assert!(
            env::var_os("CI").is_none(),
            "Microsoft's compiler isn't installed"
        );
        println!("Microsoft's compiler isn't installed, so there's nothing to compare with.");
        return;
    };
    let types = here("../sepulkit-extensions/api/sepulkit.d.ts");
    let ask = |file: &Path| {
        let output = Command::new(&tsc)
            .args("--noEmit --strict --target esnext --module esnext".split(' '))
            .args("--moduleResolution bundler --lib es2026,esnext.disposable".split(' '))
            .args("--isolatedModules --pretty false --ignoreConfig --types".split(' '))
            .arg("")
            .args([&types, file])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        // It writes the whole path.
        let cut = |line: &str| match line.split_once(name(file)) {
            Some((_, rest)) if rest.starts_with('(') => format!("{}{rest}\n", name(file)),
            _ => format!("{line}\n"),
        };
        text.lines().map(cut).collect::<String>()
    };
    let found: String = sources("tests/mistakes")
        .iter()
        .map(|file| ask(file))
        .collect();
    if env::var_os("SEPULKIT_UPDATE").is_some() {
        fs::write(here("tests/mistakes/expected.txt"), &found).unwrap();
    }
    assert_eq!(found, expected());
    for file in sources("../sepulkit-extensions/api/examples") {
        assert_eq!(ask(&file), "");
    }
}

#[test]
fn hints_say_what_to_do_instead() {
    for (name, expected) in [
        ("uses-a-timer", "`await sleep(milliseconds)`"),
        ("uses-a-package", "can only import from \"sepulkit\""),
        ("uses-node", "`session` has `readFile`"),
        ("uses-the-dom", "don't run in a browser"),
        ("missing-export", "State is a field of `extension({"),
        ("missing-export", "`text(value, { style: \"heading\" })`"),
        (
            "state-of-the-context",
            "called `sessionState`, `projectState` or `sharedState`",
        ),
        (
            "prompt-in-a-tool",
            "Only commands and panels can send prompts",
        ),
        ("async-view", "`view` can't wait"),
        ("returns-nothing", "has to return a text"),
        ("returns-data", "`JSON.stringify(value)`"),
        ("implicit-any", "`items: [] as string[]`"),
        ("unknown-tone", "The tones are normal, muted"),
        ("colour-by-name", "like `#ff8800`"),
    ] {
        let problems = problems(&here(&format!("tests/mistakes/{name}.ts")));
        let hints: Vec<_> = problems.iter().flat_map(|it| &it.hint).collect();
        let is_there = hints.iter().any(|hint| hint.contains(expected));
        assert!(is_there, "{name}: {problems:#?}");
    }
}

/// It's how most tests are written, and TypeScript would complain about the second `assert`.
#[test]
fn a_test_can_look_at_the_same_state_twice() {
    let source = |second: &str| {
        format!(
            r#"
import {{ assert, button, extension }} from "sepulkit";
export default extension({{
  name: "example",
  description: "An example.",
  sessionState: {{ light: "off" as "on" | "off" }},
  panels: {{
    main: {{
      title: "Light",
      view: ({{ sessionState }}) =>
        button({{ id: "on", label: "On", onClick: () => (sessionState.light = "on") }}),
    }},
  }},
  tests: {{
    async "goes on"({{ panel, sessionState }}) {{
      assert(sessionState.light === "off");
      await panel("main").click("on");
      {second}
    }},
  }},
}});
"#
        )
    };
    let codes = |second| {
        let problems = build(&source(second)).problems;
        problems.iter().map(|it| it.code).collect::<Vec<_>>()
    };
    assert!(codes(r#"assert(sessionState.light === "on");"#).is_empty());
    assert_eq!(codes(r#"if (sessionState.light === "on") return;"#), [2367]);
}

#[test]
fn the_examples_are_fine() {
    for file in sources("../sepulkit-extensions/api/examples") {
        let built = build(&fs::read_to_string(&file).unwrap());
        assert_eq!(built.problems, [], "{}", name(&file));
        let javascript = built.javascript.unwrap();
        assert!(javascript.contains("from \"sepulkit\""), "{javascript}");
        assert!(!javascript.contains(": string"), "{javascript}");
        assert!(built.map.unwrap().contains("\"mappings\""));
    }
}

#[test]
fn what_the_engine_lacks_is_found_only_where_it_is_used() {
    let source = r#"
import { extension, text } from "sepulkit";
interface Intl2 { eval: number }
const money = new Intl.NumberFormat("en", { style: "currency", currency: "EUR" });
const own = { eval: 1, Function: 2 };
export default extension({
  name: "example",
  description: "An example.",
  sessionState: { it: { eval: 1 } as Intl2 },
  panels: {
    main: {
      title: "A",
      view: ({ sessionState }) =>
        text(money.format(own.eval + own.Function + sessionState.it.eval) + /* no */ eval("1")),
    },
  },
});
"#;
    let found: Vec<_> = build(source)
        .problems
        .into_iter()
        .map(|it| (it.line, it.column, it.code))
        .collect();
    assert_eq!(found, [(4, 19, 0), (14, 86, 0)]);
}

#[test]
fn only_what_cannot_be_read_gives_no_javascript() {
    let javascript = |name: &str| {
        let file = here(&format!("tests/mistakes/{name}.ts"));
        build(&fs::read_to_string(file).unwrap()).javascript
    };
    assert!(javascript("syntax-error").is_none());
    assert!(javascript("misspelled-state").unwrap().contains("cuont"));
}
