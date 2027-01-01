//! How many tests have run, as test programs say it at the end.

/// `None` if nothing in there says it in a way that's known here. Those that were skipped don't count.
pub fn tests(name: &str, output: &str) -> Option<u64> {
    let lines = output.lines().map(str::trim);
    if name.starts_with("go test") {
        return tests_in_go(lines);
    }
    lines.filter_map(in_line).reduce(|one, other| one + other)
}

/// It doesn't say how many there were, unless it shows each of them.
fn tests_in_go<'a>(lines: impl Iterator<Item = &'a str>) -> Option<u64> {
    let (mut single, mut has_empty, mut has_others) = (0, false, false);
    for line in lines {
        let is_shown = ["--- PASS: ", "--- FAIL: "]
            .iter()
            .any(|it| line.starts_with(it));
        // `--- PASS: TestA/one` is a part of another one.
        single += u64::from(is_shown && !line.contains('/'));
        let is_empty = line.ends_with("[no tests to run]") || line.ends_with("[no test files]");
        has_empty |= is_empty;
        has_others |= !is_empty
            && ["ok ", "ok\t", "FAIL"]
                .iter()
                .any(|it| line.starts_with(it));
    }
    match (single, has_empty && !has_others) {
        (0, true) => Some(0),
        (0, false) => None,
        (single, _) => Some(single),
    }
}

fn in_line(line: &str) -> Option<u64> {
    /// What they say if there was nothing to do.
    const NONE: [&str; 7] = [
        "No tests executed!",
        "No tests were found!!!",
        "No test matches the given testcase filter",
        "No test is available in",
        "There are no tests to run",
        "No tests found, exiting with code 0",
        "No test files found, exiting with code 0",
    ];
    if NONE.iter().any(|it| line.contains(it)) {
        return Some(0);
    }
    // Most lines aren't about this.
    if line.len() > 300 || !line.contains(|char: char| char.is_ascii_digit()) {
        return None;
    }
    // Rust: `test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 9 filtered out; finished in 0.1s`
    if let Some(rest) = line.strip_prefix("test result:") {
        return before(rest, &["passed", "failed", "measured"]);
    }
    // nextest: `Summary [   0.105s] 3 tests run: 3 passed, 0 skipped`
    if line.starts_with("Summary [") {
        return before(line, &["tests run", "test run"]);
    }
    // unittest: `Ran 3 tests in 0.001s`, Bun: `Ran 3 tests across 1 file. [5.00ms]`
    if let Some(rest) = line.strip_prefix("Ran ") {
        return before(
            rest,
            &["tests in", "test in", "tests across", "test across"],
        );
    }
    // Jest: `Tests:  1 failed, 2 passed, 3 total`, Vitest: `Tests  1 failed | 2 passed (3)`
    if let Some(rest) = line.strip_prefix("Tests") {
        let rest = rest.trim_start_matches(':');
        // Maven: `Tests run: 3, Failures: 0, Errors: 0, Skipped: 0`. It also has such a line for each class.
        if let Some(rest) = rest.strip_prefix(" run:") {
            return number(rest).filter(|_| !line.contains("Time elapsed"));
        }
        // PHPUnit: `Tests: 3, Assertions: 5, Failures: 1.`
        let has_assertions = rest.contains("Assertions:");
        return before(rest, &["passed", "failed"])
            .or_else(|| number(rest).filter(|_| has_assertions));
    }
    if line.starts_with("[INFO] Tests run:") || line.starts_with("[ERROR] Tests run:") {
        return in_line(line.split_once("] ")?.1);
    }
    // .NET: `Passed!  - Failed:     0, Passed:     3, Skipped:     0, Total:     3, Duration: 5 ms`
    if line.starts_with("Passed!  -") || line.starts_with("Failed!  -") {
        return behind(line, &["Passed:", "Failed:"]);
    }
    if line.starts_with("Test summary: total:") {
        return behind(line, &["succeeded:", "failed:"]);
    }
    // ctest: `100% tests passed, 0 tests failed out of 3`
    if let Some((_, rest)) = line.split_once("tests failed out of ") {
        return number(rest);
    }
    // PHPUnit: `OK (3 tests, 5 assertions)`
    if let Some(rest) = line.strip_prefix("OK (") {
        return before(rest, &["tests,", "test,"]);
    }
    // Node.js: `ℹ tests 3` or `# tests 3`
    if let Some(rest) = line
        .strip_prefix("ℹ tests ")
        .or(line.strip_prefix("# tests "))
    {
        return rest.parse().ok();
    }
    // Deno: `ok | 3 passed | 0 failed (5ms)`
    if line.starts_with("ok | ") || line.starts_with("FAILED | ") {
        return before(line, &["passed", "failed"]);
    }
    // pytest: `===== 1 failed, 3 passed, 1 skipped in 0.05s =====`
    let inner = line.trim_matches(['=', ' ']);
    if inner.starts_with(|char: char| char.is_ascii_digit())
        && let Some((results, time)) = inner.rsplit_once(" in ")
        && time.split(' ').next().is_some_and(|time| {
            time.ends_with('s') && time.trim_end_matches('s').parse::<f64>().is_ok()
        })
    {
        return before(
            results,
            &["passed", "failed", "error", "errors", "xfailed", "xpassed"],
        );
    }
    if !line.starts_with(|char: char| char.is_ascii_digit()) {
        return None;
    }
    // RSpec: `3 examples, 0 failures`, minitest: `3 runs, 5 assertions, 0 failures`, ExUnit and Bats: `3 tests, 0
    // failures`
    if line.contains(" failures") || line.contains(" failure") {
        return before(
            line,
            &[
                "examples,",
                "example,",
                "runs,",
                "tests,",
                "test,",
                "doctests,",
                "doctest,",
            ],
        );
    }
    // Mocha: `3 passing (5ms)`, Playwright: `3 passed (1.2s)`
    let (count, rest) = line.split_once(' ')?;
    let (word, time) = rest.split_once(' ').unwrap_or((rest, ""));
    let is_result = ["passing", "failing", "passed", "failed", "flaky"].contains(&word);
    let is_time = time.is_empty() || time.starts_with('(') && time.ends_with(')');
    count.parse().ok().filter(|_| is_result && is_time)
}

/// The sum of all numbers that are right before one of these words.
fn before(text: &str, words: &[&str]) -> Option<u64> {
    let mut sum = None;
    for word in words {
        for (at, _) in text.match_indices(word) {
            let after = text[at + word.len()..].chars().next();
            let is_whole = word.ends_with(',') || !after.is_some_and(char::is_alphanumeric);
            let digits = text[..at].trim_end();
            let start = digits
                .trim_end_matches(|char: char| char.is_ascii_digit())
                .len();
            if is_whole && let Ok(number) = digits[start..].parse::<u64>() {
                sum = Some(sum.unwrap_or(0) + number);
            }
        }
    }
    sum
}

/// The same for those that follow one.
fn behind(text: &str, words: &[&str]) -> Option<u64> {
    let found = words
        .iter()
        .filter_map(|word| number(text.split_once(word)?.1));
    found.reduce(|one, other| one + other)
}

/// The one at the start of a text.
fn number(text: &str) -> Option<u64> {
    let text = text.trim_start();
    let end = text.find(|char: char| !char.is_ascii_digit());
    text[..end.unwrap_or(text.len())].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::tests;

    #[test]
    fn each_program_says_it_in_its_own_way() {
        for (name, output, expected) in [
            (
                "cargo test",
                "running 5 tests\n\ntest result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 9 filtered out; finished in 0.01s\n\n   Doc-tests a\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
                Some(5),
            ),
            (
                "cargo test x",
                "test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
                Some(3),
            ),
            (
                "cargo test prase",
                "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.00s",
                Some(0),
            ),
            (
                "cargo nextest run",
                "    Starting 3 tests across 1 binary (2 tests skipped)\n     Summary [   0.105s] 3 tests run: 3 passed, 2 skipped",
                Some(3),
            ),
            (
                "pytest",
                "===== 1 failed, 3 passed, 1 skipped, 2 warnings in 0.05s =====",
                Some(4),
            ),
            ("pytest -q", "....\n4 passed in 65.05s (0:01:05)", Some(4)),
            ("python -m unittest", "Ran 1 test in 0.001s\n\nOK", Some(1)),
            (
                "jest",
                "Test Suites: 1 passed, 1 total\nTests:       1 failed, 1 skipped, 2 passed, 4 total\nSnapshots:   0 total",
                Some(3),
            ),
            (
                "vitest run",
                " Test Files  1 passed (1)\n      Tests  3 passed | 1 skipped (4)\n   Start at  10:00:00",
                Some(3),
            ),
            (
                "vitest run",
                "No test files found, exiting with code 0",
                Some(0),
            ),
            (
                "mocha",
                "  a\n    ✔ b\n\n\n  12 passing (5ms)\n  1 failing\n",
                Some(13),
            ),
            (
                "playwright test",
                "Running 4 tests using 2 workers\n  1 flaky\n  3 passed (1.2s)",
                Some(4),
            ),
            (
                "node --test",
                "ℹ tests 3\nℹ suites 1\nℹ pass 3\nℹ fail 0",
                Some(3),
            ),
            (
                "node --test",
                "TAP version 13\n1..0\n# tests 0\n# pass 0",
                Some(0),
            ),
            (
                "bun test",
                " 3 pass\n 0 fail\n 3 expect() calls\nRan 3 tests across 1 file. [5.00ms]",
                Some(3),
            ),
            ("deno test", "ok | 3 passed | 0 failed (5ms)", Some(3)),
            (
                "dotnet test",
                "Passed!  - Failed:     0, Passed:    13, Skipped:     1, Total:    14, Duration: 5 ms - a.dll (net10.0)",
                Some(13),
            ),
            (
                "dotnet test",
                "Test summary: total: 4, failed: 1, succeeded: 2, skipped: 1, duration: 1.2s",
                Some(3),
            ),
            (
                "dotnet test --filter a",
                "No test matches the given testcase filter `a` in C:\\b.dll",
                Some(0),
            ),
            (
                "ctest",
                "100% tests passed, 0 tests failed out of 3",
                Some(3),
            ),
            ("ctest -R a", "No tests were found!!!", Some(0)),
            (
                "rspec",
                "Finished in 0.01 seconds\n3 examples, 0 failures, 1 pending",
                Some(3),
            ),
            (
                "rails test",
                "3 runs, 5 assertions, 0 failures, 0 errors, 0 skips",
                Some(3),
            ),
            ("mix test", "1 doctest, 3 tests, 0 failures", Some(4)),
            ("phpunit", "OK (3 tests, 5 assertions)", Some(3)),
            ("phpunit", "Tests: 3, Assertions: 5, Failures: 1.", Some(3)),
            (
                "mvn test",
                "[INFO] Tests run: 2, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.1 s -- in a\n[INFO] Tests run: 2, Failures: 0, Errors: 0, Skipped: 0",
                Some(2),
            ),
            (
                "go test ./...",
                "ok  \ta/b\t0.002s\n?   \ta/c\t[no test files]",
                None,
            ),
            (
                "go test ./... -run X",
                "testing: warning: no tests to run\nok  \ta/b\t0.002s [no tests to run]\n?   \ta/c\t[no test files]",
                Some(0),
            ),
            (
                "go test -v",
                "=== RUN   TestA\n=== RUN   TestA/one\n--- PASS: TestA (0.00s)\n    --- PASS: TestA/one (0.00s)\n--- FAIL: TestB (0.00s)\nFAIL\ta\t0.1s",
                Some(2),
            ),
            (
                "gradlew test",
                "BUILD SUCCESSFUL in 1s\n3 actionable tasks: 3 executed",
                None,
            ),
            (
                "cargo test",
                "error: could not compile `a` (lib test) due to 1 previous error",
                None,
            ),
            (
                "pytest",
                "12 files changed in 3 folders\nbuilt in 1.2s",
                None,
            ),
        ] {
            assert_eq!(tests(name, output), expected, "{name}: {output}");
        }
    }
}
