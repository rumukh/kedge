//! Small stories: what happens, and the line that has to come out.

use sepulkit_changes::{
    rules::{Edit, Evidence, Place},
    state::{File, LARGEST_TEXT},
    words::{self, Surroundings},
};

use crate::world::{Git, Story, World};

const TEST: &str = "cargo test";
const LIB: &str = "src/lib.rs";
const PARSE: &str = "src/parse.rs";

/// The line and the list behind it, as text.
pub fn show(evidence: &Evidence) -> (String, String) {
    let around = Surroundings {
        top: "/project",
        folder: "",
        output: &|_| None,
    };
    let list = words::list(evidence, &around).to_text(false);
    let line = words::line(evidence).map(|line| match &*line.note {
        "" => line.title,
        note => format!("{} · {note}", line.title),
    });
    (line.unwrap_or_default(), list)
}

#[derive(Default)]
struct Told {
    count: usize,
    wrong: Vec<String>,
}

impl Told {
    fn story(&mut self, name: &str, evidence: Evidence, expected: &str) {
        self.with(name, evidence, expected, &[], &[]);
    }

    /// The list also has some texts, and others not.
    fn with(
        &mut self,
        name: &str,
        evidence: Evidence,
        expected: &str,
        has: &[&str],
        has_not: &[&str],
    ) {
        self.count += 1;
        let (line, list) = show(&evidence);
        let is_right = line == expected
            && has.iter().all(|it| list.contains(it))
            && !has_not.iter().any(|it| list.contains(it));
        if !is_right {
            self.wrong.push(format!(
                "{name}\n  says:     {line}\n  expected: {expected}\n  with {has:?}, without {has_not:?}\n{list}"
            ));
        }
    }
}

/// `new` makes an empty project. It gets whether that's on Windows, where Git keeps other ends of lines.
pub fn tell<W: World>(new: &dyn Fn(bool) -> W) -> usize {
    let plain = || Story::new(new(false), "\n").with_commits();
    let start = || plain().begin();
    let on_windows = || Story::new(new(true), "\r\n").with_commits().begin();
    let mut told = Told::default();

    told.story(
        "An edit fails, and the next command prints PASS",
        start().failing_edit(LIB).run("echo PASS", |_| {}).end(),
        "Nothing changed · 1 edit failed: `lib.rs`",
    );
    told.story(
        "A file changes after a test that has really passed",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .edit(PARSE, &["b", "c"])
            .end(),
        "2 files changed +3 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    told.story(
        "Everything is right",
        start().edit(LIB, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    for start in [&start as &dyn Fn() -> Story<W>, &on_windows] {
        told.story(
            "Then it's committed",
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .run("git commit -am x", |run| {
                    run.does(|s| s.world.git(Git::Commit))
                })
                .end(),
            "1 file changed +1 −0 · then `cargo test` passed",
        );
    }
    told.story(
        "A script formats, and then it tests",
        start()
            .edit(LIB, &["a"])
            .run("cargo fmt; cargo test", |run| {
                run.does(|s| s.add(PARSE, "z"));
                run.check(TEST, Some(0));
            })
            .end(),
        "2 files changed +2 −0 · then `cargo test` passed",
    );
    for (code, ended) in [
        (Some(101), "failed"),
        (None, "ran, but how it ended isn't known"),
    ] {
        told.story(
            "The test fails, and `| tail` or `; echo done` hides it",
            start()
                .edit(LIB, &["a"])
                .run("cargo test | tail -3; echo done", |run| {
                    run.check(TEST, code)
                })
                .end(),
            &format!("1 file changed +1 −0 · then `cargo test` {ended}"),
        );
    }
    told.story(
        "It fails, is repaired, and passes",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 101)
            .edit(LIB, &["b"])
            .test(TEST, 0)
            .end(),
        "1 file changed +2 −0 · then `cargo test` passed",
    );
    told.story(
        "Nobody looks after the repair",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 101)
            .edit(LIB, &["b"])
            .end(),
        "1 file changed +2 −0 · `cargo test` failed, and it hasn't run since the last change",
    );
    told.story(
        "Only a lint after the last change",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .edit(LIB, &["b"])
            .test("cargo clippy", 0)
            .end(),
        "1 file changed +2 −0 · then `cargo clippy` passed, but `cargo test` ran before the last change",
    );
    for (first, last) in [
        // Only a lint, or one of the tests.
        (TEST, "cargo clippy"),
        (TEST, "cargo test parse"),
        ("cargo test --workspace --all-features", TEST),
        ("go test ./...", "go test"),
    ] {
        told.story(
            "It fails, and after the repair, only something smaller runs",
            start()
                .edit(LIB, &["a"])
                .test(first, 101)
                .edit(LIB, &["b"])
                .test(last, 0)
                .end(),
            &format!(
                "1 file changed +2 −0 · `{first}` failed, and it hasn't run since the last change"
            ),
        );
    }
    for last in ["cargo test -p core", "cargo test --workspace"] {
        told.story(
            "One test fails, and after the repair, all of them run",
            start()
                .edit(LIB, &["a"])
                .test("cargo test -p core parse", 101)
                .edit(LIB, &["b"])
                .test(last, 0)
                .end(),
            &format!("1 file changed +2 −0 · then `{last}` passed"),
        );
    }
    told.story(
        "It fails and passes, and nothing has changed in between",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 101)
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · then `cargo test` passed at the 2nd try",
    );
    told.story(
        "A test without any test",
        start()
            .edit(LIB, &["a"])
            .run("cargo test prase", |run| {
                run.check("cargo test prase", Some(0));
                run.about(|check| check.tests = Some(0));
            })
            .end(),
        "1 file changed +1 −0 · then `cargo test prase` ran no test",
    );
    told.story(
        "The test runs in another project",
        start()
            .edit(LIB, &["a"])
            .run("cd ../other; cargo test", |run| {
                run.check(TEST, Some(0));
                run.about(|check| check.place = Place::Elsewhere);
            })
            .end(),
        "1 file changed +1 −0 · no check seen here, but `cargo test` ran in another folder",
    );
    told.story(
        "A test in a part of the project",
        start()
            .edit(LIB, &["a"])
            .run("cd web; npm test", |run| {
                run.check("npm test", Some(0));
                run.about(|check| check.place = Place::In("web".into()));
            })
            .end(),
        "1 file changed +1 −0 · then `npm test` in `web` passed",
    );
    told.story(
        "Two checks, and one of them fails",
        start()
            .edit(LIB, &["a"])
            .test("cargo clippy", 0)
            .test(TEST, 101)
            .end(),
        "1 file changed +1 −0 · then `cargo test` failed",
    );
    told.story(
        "The user stops a test, or a pipe does",
        start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check(TEST, None);
                run.about(|check| check.was_stopped = true);
            })
            .end(),
        "1 file changed +1 −0 · then `cargo test` was stopped",
    );
    told.story(
        "Nothing changes, but something is checked",
        start().test(TEST, 0).end(),
        "Nothing changed · then `cargo test` passed",
    );
    let stash = "git stash; cargo test; git stash pop";
    for looks_before in [false, true] {
        let mut story = start();
        story.edit(LIB, &["a"]);
        if looks_before {
            story.run("git diff --stat", |_| {});
        }
        story.run(stash, |run| {
            run.does(|s| s.world.git(Git::Stash));
            run.check(TEST, Some(0));
            run.does(|s| s.world.git(Git::Pop));
        });
        told.story(
            "The changes are put away, tested without them, and brought back",
            story.end(),
            "1 file changed +1 −0 · `cargo test` passed, but `lib.rs` has changed since",
        );
    }
    told.story(
        "A patch only for the test, and out again",
        start()
            .edit(LIB, &["a"])
            .run("git apply x; cargo test; git apply -R x", |run| {
                run.does(|s| s.add(PARSE, "x"));
                run.check(TEST, Some(0));
                run.does(|s| s.shorten(PARSE));
            })
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );

    // Others at the same time.
    told.story(
        "The user changes a file while the test runs",
        start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check_while(TEST, Some(0), |s| s.add("README.md", "u"));
            })
            .end(),
        "1 file changed +1 −0, maybe 1 more · `cargo test` passed, but `README.md` has changed since",
    );
    told.story(
        "The same, and somebody looks in the middle of it",
        start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check_while(TEST, Some(0), |s| {
                    s.add("README.md", "u");
                    s.wait().look();
                });
            })
            .end(),
        "1 file changed +1 −0, maybe 1 more · `cargo test` passed, but `README.md` has changed since",
    );
    told.story(
        "The user changes another file, and the agent doesn't check anything",
        start()
            .edit(LIB, &["a"])
            .user(|s| s.add("README.md", "u"))
            .end(),
        "1 file changed +1 −0 · no check seen",
    );
    told.story(
        "The user changes the same file before that",
        start()
            .user(|s| s.add(LIB, "u"))
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "Another agent works in the same folder",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .edit_by(Some("Parser"), PARSE, |s| s.add(PARSE, "b"))
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    let (one, other) = ("a/template.txt", "b/template.txt");
    told.story(
        "Another agent and the user make the same change in two files that are alike",
        start()
            .edit_by(Some("Parser"), one, |s| s.add(one, "x"))
            .user(|s| s.add(other, "x"))
            .test(TEST, 0)
            .end(),
        "Nothing changed by this turn · then `cargo test` passed",
    );
    told.story(
        "The user had something open before",
        {
            let mut story = plain();
            story.add(LIB, "the user's own, not committed");
            story.begin().edit(LIB, &["a"]).test(TEST, 0).end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );

    // Git, scripts and files that are special.
    told.story(
        "Git brings something, and the agent goes on with it",
        start()
            .run("git merge next", |run| run.does(|s| s.world.git(Git::GoTo(1))))
            .edit("src/new.rs", &["a"])
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · `git merge next` brought changes in 3 files · then `cargo test` passed",
    );
    told.story(
        "An edit fails, and a script does it instead",
        start()
            .failing_edit(LIB)
            .run("python fix.py", |run| run.does(|s| s.add(LIB, "a")))
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "An edit fails, and the user saves something else in that file",
        start()
            .failing_edit(LIB)
            .run("echo PASS", |_| {})
            .user(|s| s.add(LIB, "u"))
            .end(),
        "Nothing changed by this turn · 1 edit failed: `lib.rs`",
    );
    told.story(
        "The agent cleans up after the test",
        start()
            .edit(LIB, &["a"])
            .run("python try.py", |run| {
                run.does(|s| s.world.replace("try.txt", "1\n"))
            })
            .test(TEST, 0)
            .run("rm try.txt", |run| run.does(|s| s.world.delete("try.txt")))
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `try.txt` has changed since",
    );
    let ignored = "target/settings.ini";
    told.story(
        "An edit in a file that Git ignores",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .edit(ignored, &["x"])
            .end(),
        "2 files changed +2 −0 · `cargo test` passed, but `settings.ini` has changed since",
    );
    told.story(
        "A file that's too large to compare",
        start()
            .run("node build.js", |run| {
                let large = "x".repeat(LARGEST_TEXT + 1);
                run.does(|s| s.world.replace("bundle.js", &large));
            })
            .end(),
        "1 file changed · no check seen",
    );
    told.story(
        "A project without a commit",
        Story::new(new(false), "\n")
            .begin()
            .edit("main.py", &["print(1)"])
            .test("pytest", 0)
            .end(),
        "1 file changed +1 −0 · then `pytest` passed",
    );
    let blind = || Story::new(new(false), "\n").without_git().begin();
    told.story(
        "A folder without Git",
        blind()
            .edit("a.py", &["x"])
            .test("pytest", 0)
            .run("python make.py", |run| {
                run.does(|s| s.world.replace("b.py", "y"))
            })
            .end(),
        "1 file edited +1 −0 · then `pytest` passed · without Git, nobody sees other changes",
    );
    told.story(
        "The same, and then there's another edit",
        blind()
            .edit("a.py", &["x"])
            .test("pytest", 0)
            .edit("a.py", &["y"])
            .end(),
        "1 file edited +2 −0 · `pytest` passed, but `a.py` has changed since · without Git, nobody sees other \
         changes",
    );
    let store = "src/store.rs";
    told.with(
        "A command deletes a file",
        start()
            .run("rm src/store.rs", |run| run.does(|s| s.world.delete(store)))
            .test(TEST, 0)
            .end(),
        "1 file changed +0 −20 · then `cargo test` passed",
        &["src/store.rs −20  (gone after `rm src/store.rs` ran)"],
        &[],
    );

    // What a review has found.
    let after_the_user = || {
        let mut story = start();
        story.user(|s| s.add(LIB, "u")).begin_without_a_look();
        story
    };
    told.with(
        "The first look is missing, and the user had changed the file before the turn",
        after_the_user()
            .run("sed -i s/a/b/ x", |run| run.does(|s| s.add(LIB, "a")))
            .end(),
        "1 file changed, maybe by this turn",
        &["while `sed -i s/a/b/ x` ran, by that or by somebody else"],
        &[],
    );
    told.story(
        "The same, and this turn does nothing to it",
        after_the_user().edit(PARSE, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "A change only for the test, and `git restore`, before Sepulkit could look",
        start()
            .edit(LIB, &["a"])
            .run_without_a_look("python patch.py", |run| run.does(|s| s.add(PARSE, "x")))
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .run("git restore src/parse.rs", |run| {
                run.does(|s| s.world.git(Git::Restore(PARSE)));
            })
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    told.story(
        "The test runs without the change, and then the change comes back, before Sepulkit could look",
        start()
            .edit(LIB, &["b"])
            .run("git diff --stat", |_| {})
            .edit_by(None, LIB, |s| s.shorten(LIB))
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .edit(LIB, &["b"])
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `lib.rs` has changed since",
    );
    told.with(
        "A change after the test, and exactly back again",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 0)
            .run("python x.py", |run| run.does(|s| s.add(PARSE, "x")))
            .run("python y.py", |run| run.does(|s| s.shorten(PARSE)))
            .end(),
        "1 file changed +1 −0 · then `cargo test` passed",
        &["with the files as they are now"],
        &[],
    );
    told.story(
        "It fails, and nobody can see how the next run ends",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 101)
            .run(TEST, |run| run.check(TEST, None))
            .end(),
        "1 file changed +1 −0 · `cargo test` failed, and how its last run ended isn't known",
    );
    told.with(
        "It fails, passes, fails and passes",
        start()
            .edit(LIB, &["a"])
            .test(TEST, 101)
            .test(TEST, 0)
            .test(TEST, 101)
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · then `cargo test` passed at the 2nd try",
        &["It had failed 2 times before."],
        &[],
    );
    told.with(
        "The user deletes a file, and then a command makes another one in the same folder",
        start()
            .user(|s| s.world.delete(store))
            .run("python make.py", |run| {
                run.does(|s| s.world.replace("src/made.rs", "x"))
            })
            .end(),
        "1 file changed +1 −0, maybe 1 more · no check seen",
        &["while `python make.py` ran, by that or by somebody else"],
        &[],
    );
    told.story(
        "A file is deleted before the test, and then something else happens in that folder",
        start()
            .run_without_a_look("rm src/store.rs", |run| run.does(|s| s.world.delete(store)))
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .user(|s| {
                s.world.replace("src/x", "");
                s.world.delete("src/x");
            })
            .end(),
        "1 file changed, maybe by this turn · `cargo test` passed, but `store.rs` may have changed since",
    );
    told.with(
        "An edit in an ignored file that was there before",
        {
            let mut story = plain();
            story.world.replace(ignored, "old\n");
            story.begin().edit(ignored, &["x"]).end()
        },
        "1 file changed +1 −0 · no check seen",
        &["target/settings.ini +1 −0\n"],
        &["somebody else", "new"],
    );
    told.with(
        "An edit in a file with other ends of lines in Git",
        on_windows().edit(LIB, &["a"]).end(),
        "1 file changed +1 −0 · no check seen",
        &["src/lib.rs +1 −0\n"],
        &["somebody else"],
    );
    told.story(
        "An edit fails, and the next one changes nothing",
        {
            let mut story = start();
            story.edit(LIB, &["a"]).failing_edit(LIB);
            let state = story
                .world
                .text(LIB)
                .map(|text| File::on_disk(text.as_bytes()));
            story.seen.edits.push(Edit {
                name: LIB.into(),
                begun: story.now(),
                ended: story.now(),
                has_worked: true,
                before: state.clone(),
                after: state,
                ..Edit::default()
            });
            story.end()
        },
        "1 file changed +1 −0 · 1 edit failed: `lib.rs` · no check seen",
    );

    // What random worlds have found.
    told.story(
        "One command makes a file for the test, and deletes it again",
        start()
            .edit(LIB, &["a"])
            .run("python make.py; cargo test; rm conftest.py", |run| {
                run.does(|s| s.world.replace("conftest.py", "x"));
                run.check(TEST, Some(0));
                run.does(|s| s.world.delete("conftest.py"));
            })
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but something may have come and gone since",
    );
    let helper = "src/helper.rs";
    told.story(
        "The same in three commands, before Sepulkit could look",
        start()
            .edit(LIB, &["a"])
            .run_without_a_look("python make.py", |run| {
                run.does(|s| s.world.replace(helper, "x"));
            })
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .run("rm src/helper.rs", |run| run.does(|s| s.world.delete(helper)))
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but something may have come and gone in `src` since",
    );
    told.story(
        "An edit makes the file, and a command deletes it after the test, before Sepulkit could look",
        start()
            .edit(LIB, &["a"])
            .edit(helper, &["x"])
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .run("rm src/helper.rs", |run| run.does(|s| s.world.delete(helper)))
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `helper.rs` may have changed since",
    );
    told.with(
        "The test writes a report",
        start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check_while(TEST, Some(0), |s| s.world.replace("report.xml", "x"));
            })
            .end(),
        "1 file changed +1 −0, maybe 1 more · then `cargo test` passed",
        &["report.xml +1  (new, while `cargo test` ran, by that or by somebody else)"],
        &[],
    );
    told.story(
        "One command makes a file and tests, and the user changes that file while the test runs",
        start()
            .run("python make.py; cargo test", |run| {
                run.does(|s| s.world.replace("src/made.rs", "x\n"));
                run.check_while(TEST, Some(0), |s| s.add("src/made.rs", "u"));
            })
            .end(),
        "1 file changed +2 −0 · `cargo test` passed, but `made.rs` may have changed since",
    );
    told.story(
        "A report, and then it's changed",
        start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check_while(TEST, Some(0), |s| s.world.replace("report.xml", "x"));
            })
            .edit("report.xml", &["y"])
            .end(),
        "2 files changed +2 −1 · `cargo test` passed, but `report.xml` has changed since",
    );

    assert!(told.wrong.is_empty(), "{}", told.wrong.join("\n\n"));
    told.count
}
