//! What a file is for, as far as its name tells.

/// Everything in these belongs to tests, like in all folders that have `test` as their first or last word.
const FOLDERS: &str = "__snapshots__ cypress e2e testdata";

/// Only tests end with these.
const ENDINGS: &str = "bats feature robot snap t";

/// Here, a file is a test if its last word is one of the second list. In other languages, a `spec` can be anything.
const SPECS: &str = "cjs coffee cr cts groovy hs js jsx kt lua mjs mts php rb scala swift ts tsx";
const SPEC: &str = "cy e2e spec";

/// What's in such a file isn't code, so its name alone says nothing. A `test.yml` is often only about who runs them.
const DATA: &str = "adoc cfg conf css csv gif html ico ini jpeg jpg json jsonc lock log md pdf png rst scss svg toml \
     tsv txt webp xml yaml yml";

/// What's about the project itself, also in a folder with tests.
const PROJECT: &str = "adoc csproj fsproj gradle lock md rst sln toml vbproj";
const FILES: &str = ".gitignore build.gradle.kts cmakelists.txt makefile package-lock.json package.json pnpm-lock.yaml \
     pom.xml tsconfig.json";

/// In these, a `test.ts` is the command with that name.
const COMMANDS: &str = "bin cli cmd command commands subcommands";

fn has(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|it| it == word)
}

/// Whether a file is a test, or belongs to one, such as the picture that should come out. If a file has tests next to
/// other code, its name doesn't say that.
pub fn is_test(name: &str) -> bool {
    let (folders, file) = name.rsplit_once('/').unwrap_or(("", name));
    let in_any = |is_it: &dyn Fn(&str) -> bool| folders.split('/').any(is_it);
    // With upper and lower case, because that can be all there is between two words.
    let start = words(file.rsplit_once('.').map_or(file, |(start, _)| start));
    let file = file.to_lowercase();
    let end = file.rsplit_once('.').map_or("", |(_, end)| end);
    if has(ENDINGS, end) {
        return true;
    }
    if has(PROJECT, end) || has(FILES, &file) {
        return false;
    }
    if in_any(&|it| has(FOLDERS, &it.to_lowercase()) || are_about_tests(&words(it))) {
        return true;
    }
    let is_spec = start.last().is_some_and(|last| has(SPEC, last)) || in_any(&|it| it == "spec");
    if is_spec && has(SPECS, end) {
        return true;
    }
    let is_command = start.len() == 1 && in_any(&|it| has(COMMANDS, it));
    let is_code = !end.is_empty() && !has(DATA, end);
    is_code && !is_command && (are_about_tests(&start) || file == "conftest.py")
}

/// Whether the first or the last one of these words says so.
fn are_about_tests(words: &[String]) -> bool {
    let is_it = |word: &String| {
        let word = word.trim_end_matches(|it: char| it.is_ascii_digit());
        ["test", "tests", "unittest", "unittests"].contains(&word)
    };
    words.first().is_some_and(is_it) || words.last().is_some_and(is_it)
}
/// The words in a name, in lower case. `PriceListTest` has three, and so has `price-list.test`.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut letters = name.chars().peekable();
    let mut was_small = false;
    while let Some(letter) = letters.next() {
        let is_next_small = letters.peek().is_some_and(|next| next.is_lowercase());
        let is_new = letter.is_uppercase() && (was_small || is_next_small);
        if is_new || !letter.is_alphanumeric() {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| letter.is_alphanumeric()) {
            word.extend(letter.to_lowercase());
        }
        was_small = letter.is_lowercase() || letter.is_numeric();
    }
    words.retain(|word| !word.is_empty());
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_is_known_by_its_name() {
        for name in [
            "tests/prices.rs",
            "crates/sepulkit-tests/src/rig.rs",
            "src/document/tests.rs",
            "src/shell/tests/windows.rs",
            "test_prices.py",
            "pkg/prices_test.go",
            "pkg/testdata/prices.golden",
            "conftest.py",
            "web/src/prices.test.ts",
            "web/src/prices.spec.tsx",
            "web/src/__tests__/prices.js",
            "web/src/__tests__/__snapshots__/prices.js.snap",
            "web/e2e/login.ts",
            "web/login.cy.ts",
            "app/src/test/java/a/PriceListTest.java",
            "app/src/androidTest/kotlin/Start.kt",
            "a/PriceTests2.java",
            "a/TestPrices.java",
            "a/HTTPTest.kt",
            "Shop.Tests/Prices.cs",
            "Shop.Tests/expected.json",
            "spec/prices_spec.rb",
            "spec/spec_helper.rb",
            "ShopSpec.scala",
            "base_unittest.cc",
            "t/basic.t",
            "test.py",
            "run_tests.sh",
            "Prices.Tests.ps1",
        ] {
            assert!(is_test(name), "{name}");
        }
        for name in [
            "src/prices.rs",
            "src/latest.rs",
            "src/contest/mod.rs",
            "src/testing.rs",
            "src/tool_spec.rs",
            "src/attestation.py",
            "docs/spec/chat.md",
            "openapi.spec.yaml",
            "sepulkit.spec",
            "src/commands/test.ts",
            "tests/README.md",
            "tests/Cargo.toml",
            "crates/sepulkit-tests/Cargo.toml",
            "Shop.Tests/Shop.Tests.csproj",
            ".github/workflows/test.yml",
            "test.txt",
            "TESTING.md",
            "web/vitest.config.ts",
            "Makefile",
            "",
        ] {
            assert!(!is_test(name), "{name}");
        }
    }
}
