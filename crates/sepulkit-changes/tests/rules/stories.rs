//! Small stories: what happens, and the line that has to come out.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use sepulkit_changes::{
    rules::{Edit, Evidence, Place},
    state::{File, LARGEST_TEXT},
    words::{self, Surroundings},
};

use crate::{
    fake::Fake,
    world::{Git, Story, World},
};

const TEST: &str = "cargo test";
const LIB: &str = "src/lib.rs";
const PARSE: &str = "src/parse.rs";

/// The line and the list behind it, as text.
pub fn show(evidence: &Evidence) -> (String, String) {
    let around = Surroundings {
        top: "/project",
        folder: "",
        output: &|_| None,
        can_undo: true,
    };
    let list = words::list(evidence, &around).to_text(false);
    let line = words::line(evidence).map(|line| match &*line.note {
        "" => line.title,
        note => format!("{} · {note}", line.title),
    });
    (line.unwrap_or_default(), list)
}

/// All stories. They run side by side, because most of their time is for clocks and disks.
struct Told<'a>(Vec<One<'a>>);

struct One<'a> {
    name: &'static str,
    story: Box<dyn Fn() -> Evidence + Send + Sync + 'a>,
    /// If it depends on the disk, there can be two lines with a `|` between them.
    expected: String,
    /// What the list has, and what it doesn't have.
    has: Vec<&'static str>,
    has_not: Vec<&'static str>,
}

impl<'a> Told<'a> {
    fn story(
        &mut self,
        name: &'static str,
        story: impl Fn() -> Evidence + Send + Sync + 'a,
        expected: &str,
    ) {
        self.with(name, story, expected, &[], &[]);
    }

    fn with(
        &mut self,
        name: &'static str,
        story: impl Fn() -> Evidence + Send + Sync + 'a,
        expected: &str,
        has: &[&'static str],
        has_not: &[&'static str],
    ) {
        self.0.push(One {
            name,
            story: Box::new(story),
            expected: expected.into(),
            has: has.into(),
            has_not: has_not.into(),
        });
    }

    fn run(&self) -> usize {
        const SIDE_BY_SIDE: usize = 4;
        let Self(all) = self;
        let (next, wrong) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
        let work = || {
            while let Some(one) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                wrong.lock().unwrap().extend(one.what_is_wrong());
            }
        };
        thread::scope(|scope| {
            for _ in 0..SIDE_BY_SIDE {
                scope.spawn(work);
            }
        });
        let wrong = wrong.into_inner().unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
        all.len()
    }
}

impl One<'_> {
    fn what_is_wrong(&self) -> Option<String> {
        let (line, list) = show(&(self.story)());
        let is_right = self.expected.split('|').any(|it| it == line)
            && self.has.iter().all(|it| list.contains(it))
            && !self.has_not.iter().any(|it| list.contains(it));
        (!is_right).then(|| {
            format!(
                "{}\n  says:     {line}\n  expected: {}\n  with {:?}, without {:?}\n{list}",
                self.name, self.expected, self.has, self.has_not
            )
        })
    }
}
/// `new` makes an empty project. It gets whether that's on Windows, where Git keeps other ends of lines.
///
/// `with_restarts`: Sepulkit ends and begins again after each step. That mustn't make a difference.
pub fn tell<W: World>(new: &(dyn Fn(bool) -> W + Sync), with_restarts: bool) -> usize {
    let new = &|on_windows: bool| {
        let end_of_line = if on_windows { "\r\n" } else { "\n" };
        let story = Story::new(new(on_windows), end_of_line);
        match with_restarts {
            true => story.with_restarts(),
            false => story,
        }
    };
    let plain = &|| new(false).with_commits();
    let start = &|| plain().begin();
    let on_windows = &|| new(true).with_commits().begin();
    let blind = &|| new(false).without_git().begin();
    let after_the_user = &|| {
        let mut story = start();
        story.user(|s| s.add(LIB, "u")).begin_without_a_look();
        story
    };
    let after_an_hour = &|| {
        let mut story = start();
        story.edit(LIB, &["a"]).end();
        story.rest().begin_without_a_look();
        story
    };
    let in_a_hurry = &|| {
        let mut story = plain();
        story.begin_without_a_look();
        story
    };
    let mut told = Told(Vec::new());

    told.story(
        "An edit and a test come before anybody had time to look",
        move || in_a_hurry().edit(LIB, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "An edit stops the first look, and the next one begins in the same millisecond",
        move || {
            let mut story = in_a_hurry();
            story.edit_at_once(LIB, &["a"]).look().end()
        },
        "1 file changed +1 −0 · no check seen",
    );
    told.story(
        "Somebody changes a file after such a test",
        move || {
            let mut story = in_a_hurry();
            story.edit(LIB, &["a"]).test(TEST, 0);
            story.user(|s| s.add(PARSE, "u")).end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    told.story(
        "Somebody deletes a file while such a test runs",
        move || {
            let mut story = in_a_hurry();
            story.edit(LIB, &["a"]);
            let delete = |s: &mut Story<W>| s.world.delete("README.md");
            story.run(TEST, |run| run.check_while(TEST, Some(0), delete));
            story.end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but something may have come and gone since",
    );
    told.story(
        "An edit fails, and the next command prints PASS",
        move || start().failing_edit(LIB).run("echo PASS", |_| {}).end(),
        "Nothing changed · 1 edit failed: `lib.rs`",
    );
    told.story(
        "A file changes after a test that has really passed",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .edit(PARSE, &["b", "c"])
                .end()
        },
        "2 files changed +3 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    told.story(
        "Everything is right",
        move || start().edit(LIB, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    for start in [start as &(dyn Fn() -> Story<W> + Sync), on_windows] {
        told.story(
            "Then it's committed",
            move || {
                start()
                    .edit(LIB, &["a"])
                    .test(TEST, 0)
                    .run("git commit -am x", |run| {
                        run.does(|s| s.world.git(Git::Commit))
                    })
                    .end()
            },
            "1 file changed +1 −0 · then `cargo test` passed",
        );
    }
    told.story(
        "A script formats, and then it tests",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("cargo fmt; cargo test", |run| {
                    run.does(|s| s.add(PARSE, "z"));
                    run.check(TEST, Some(0));
                })
                .end()
        },
        "2 files changed +2 −0 · then `cargo test` passed",
    );
    for (code, ended) in [
        (Some(101), "failed"),
        (None, "ran, but how it ended isn't known"),
    ] {
        told.story(
            "The test fails, and `| tail` or `; echo done` hides it",
            move || {
                start()
                    .edit(LIB, &["a"])
                    .run("cargo test | tail -3; echo done", |run| {
                        run.check(TEST, code)
                    })
                    .end()
            },
            &format!("1 file changed +1 −0 · then `cargo test` {ended}"),
        );
    }
    told.story(
        "It fails, is repaired, and passes",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 101)
                .edit(LIB, &["b"])
                .test(TEST, 0)
                .end()
        },
        "1 file changed +2 −0 · then `cargo test` passed",
    );
    told.story(
        "Nobody looks after the repair",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 101)
                .edit(LIB, &["b"])
                .end()
        },
        "1 file changed +2 −0 · `cargo test` failed, and it hasn't run since the last change",
    );
    told.story(
        "Only a lint after the last change",
        move || start()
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
            move || {
                start()
                    .edit(LIB, &["a"])
                    .test(first, 101)
                    .edit(LIB, &["b"])
                    .test(last, 0)
                    .end()
            },
            &format!(
                "1 file changed +2 −0 · `{first}` failed, and it hasn't run since the last change"
            ),
        );
    }
    for last in ["cargo test -p core", "cargo test --workspace"] {
        told.story(
            "One test fails, and after the repair, all of them run",
            move || {
                start()
                    .edit(LIB, &["a"])
                    .test("cargo test -p core parse", 101)
                    .edit(LIB, &["b"])
                    .test(last, 0)
                    .end()
            },
            &format!("1 file changed +2 −0 · then `{last}` passed"),
        );
    }
    told.story(
        "It fails and passes, and nothing has changed in between",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 101)
                .test(TEST, 0)
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed at the 2nd try",
    );
    told.story(
        "A test without any test",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("cargo test prase", |run| {
                    run.check("cargo test prase", Some(0));
                    run.about(|check| check.tests = Some(0));
                })
                .end()
        },
        "1 file changed +1 −0 · then `cargo test prase` ran no test",
    );
    told.story(
        "The test runs in another project",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("cd ../other; cargo test", |run| {
                    run.check(TEST, Some(0));
                    run.about(|check| check.place = Place::Elsewhere);
                })
                .end()
        },
        "1 file changed +1 −0 · no check seen here, but `cargo test` ran in another folder",
    );
    told.story(
        "A test in a part of the project",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("cd web; npm test", |run| {
                    run.check("npm test", Some(0));
                    run.about(|check| check.place = Place::In("web".into()));
                })
                .end()
        },
        "1 file changed +1 −0 · then `npm test` in `web` passed",
    );
    told.story(
        "Two checks, and one of them fails",
        move || {
            start()
                .edit(LIB, &["a"])
                .test("cargo clippy", 0)
                .test(TEST, 101)
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` failed",
    );
    told.story(
        "The user stops a test, or a pipe does",
        move || {
            start()
                .edit(LIB, &["a"])
                .run(TEST, |run| {
                    run.check(TEST, None);
                    run.about(|check| check.was_stopped = true);
                })
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` was stopped",
    );
    told.story(
        "Nothing changes, but something is checked",
        move || start().test(TEST, 0).end(),
        "Nothing changed · then `cargo test` passed",
    );
    let stash = "git stash; cargo test; git stash pop";
    for looks_before in [false, true] {
        told.story(
            "The changes are put away, tested without them, and brought back",
            move || {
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
                story.end()
            },
            "1 file changed +1 −0 · `cargo test` passed, but `lib.rs` has changed since",
        );
    }
    told.story(
        "A patch only for the test, and out again",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("git apply x; cargo test; git apply -R x", |run| {
                    run.does(|s| s.add(PARSE, "x"));
                    run.check(TEST, Some(0));
                    run.does(|s| s.shorten(PARSE));
                })
                .end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );

    // Others at the same time.
    told.story(
        "The user changes a file while the test runs",
        move || start()
            .edit(LIB, &["a"])
            .run(TEST, |run| {
                run.check_while(TEST, Some(0), |s| s.add("README.md", "u"));
            })
            .end(),
        "1 file changed +1 −0, maybe 1 more · `cargo test` passed, but `README.md` has changed since",
    );
    told.story(
        "The same, and somebody looks in the middle of it",
        move || start()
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
        move || {
            start()
                .edit(LIB, &["a"])
                .user(|s| s.add("README.md", "u"))
                .end()
        },
        "1 file changed +1 −0 · no check seen",
    );
    told.story(
        "The user changes the same file before that",
        move || {
            start()
                .user(|s| s.add(LIB, "u"))
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "Another agent works in the same folder",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .edit_by(Some("Parser"), PARSE, |s| s.add(PARSE, "b"))
                .end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    let (one, other) = ("a/template.txt", "b/template.txt");
    told.story(
        "Another agent and the user make the same change in two files that are alike",
        move || {
            start()
                .edit_by(Some("Parser"), one, |s| s.add(one, "x"))
                .user(|s| s.add(other, "x"))
                .test(TEST, 0)
                .end()
        },
        "Nothing changed by this turn · then `cargo test` passed",
    );
    told.story(
        "The user had something open before",
        move || {
            let mut story = plain();
            story.add(LIB, "the user's own, not committed");
            story.begin().edit(LIB, &["a"]).test(TEST, 0).end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );

    // Git, scripts and files that are special.
    told.story(
        "Git brings something, and the agent goes on with it",
        move || start()
            .run("git merge next", |run| run.does(|s| s.world.git(Git::GoTo(1))))
            .edit("src/new.rs", &["a"])
            .test(TEST, 0)
            .end(),
        "1 file changed +1 −0 · `git merge next` brought changes in 3 files · then `cargo test` passed",
    );
    told.story(
        "An edit fails, and a script does it instead",
        move || {
            start()
                .failing_edit(LIB)
                .run("python fix.py", |run| run.does(|s| s.add(LIB, "a")))
                .test(TEST, 0)
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "An edit fails, and the user saves something else in that file",
        move || {
            start()
                .failing_edit(LIB)
                .run("echo PASS", |_| {})
                .user(|s| s.add(LIB, "u"))
                .end()
        },
        "Nothing changed by this turn · 1 edit failed: `lib.rs`",
    );
    told.story(
        "The agent cleans up after the test",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("python try.py", |run| {
                    run.does(|s| s.world.replace("try.txt", "1\n"))
                })
                .test(TEST, 0)
                .run("rm try.txt", |run| run.does(|s| s.world.delete("try.txt")))
                .end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but `try.txt` has changed since",
    );
    let ignored = "target/settings.ini";
    told.story(
        "An edit in a file that Git ignores",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .edit(ignored, &["x"])
                .end()
        },
        "2 files changed +2 −0 · `cargo test` passed, but `settings.ini` has changed since",
    );
    told.story(
        "A file that's too large to compare",
        move || {
            start()
                .run("node build.js", |run| {
                    let large = "x".repeat(LARGEST_TEXT + 1);
                    run.does(|s| s.world.replace("bundle.js", &large));
                })
                .end()
        },
        "1 file changed · no check seen",
    );

    // On Windows, a copy has the time of the last change of its original. Elsewhere, people hear more.
    let copies_keep_time = new(false).world.copies_keep_time();
    let here = |on_windows: &'static str, elsewhere| match copies_keep_time {
        true => on_windows,
        false => elsewhere,
    };
    told.with(
        "A command copies a file to a new one and over another one",
        move || {
            start()
                .run(
                    "cp src/parse.rs src/lib.rs; cp src/parse.rs new.rs",
                    |run| {
                        run.does(|s| s.world.copy(PARSE, LIB));
                        run.does(|s| s.world.copy(PARSE, "new.rs"));
                    },
                )
                .test(TEST, 0)
                .end()
        },
        "2 files changed +40 −20 · then `cargo test` passed",
        &["new.rs +20  (new, while", "src/lib.rs +20 −20  (while"],
        &["somebody else"],
    );
    told.with(
        "A command copies what an edit has just changed",
        move || {
            start()
                .edit(PARSE, &["a"])
                .run("cp src/parse.rs src/lib.rs", |run| {
                    run.does(|s| s.world.copy(PARSE, LIB));
                })
                .test(TEST, 0)
                .end()
        },
        "2 files changed +22 −20 · then `cargo test` passed",
        &[],
        &["somebody else"],
    );
    told.with(
        "A command copies what somebody else has just changed",
        move || {
            start()
                .user(|s| s.add(PARSE, "u"))
                .run("cp src/parse.rs src/lib.rs", |run| {
                    run.does(|s| s.world.copy(PARSE, LIB));
                })
                .test(TEST, 0)
                .end()
        },
        here(
            "2 files changed, maybe by this turn · then `cargo test` passed",
            "1 file changed +21 −20 · then `cargo test` passed",
        ),
        &["by somebody else"],
        &[],
    );
    told.with(
        "A script copies what it has just changed",
        move || {
            start()
                .run("python make.py", |run| {
                    run.does(|s| s.world.write(PARSE, "a\n"));
                    run.does(|s| s.world.copy(PARSE, LIB));
                })
                .test(TEST, 0)
                .end()
        },
        "2 files changed +2 −40 · then `cargo test` passed",
        &[],
        &["somebody else"],
    );
    told.story(
        "A test passes, and the same command copies a file over another one",
        move || {
            start()
                .run("cargo test; cp src/parse.rs src/lib.rs", |run| {
                    run.check(TEST, Some(0));
                    run.does(|s| s.world.copy(PARSE, LIB));
                })
                .end()
        },
        here(
            "1 file changed +20 −20 · `cargo test` passed, but `lib.rs` may have changed since",
            "1 file changed +20 −20 · `cargo test` passed, but `lib.rs` has changed since",
        ),
    );
    for (name, command) in [
        (
            "Somebody copies a file while a script runs",
            "python make.py",
        ),
        (
            "Somebody copies a file while a command runs that names it",
            "rustfmt src/lib.rs",
        ),
    ] {
        told.with(
            name,
            move || {
                start()
                    .run(command, |run| {
                        run.does(|s| s.world.copy(PARSE, LIB));
                    })
                    .end()
            },
            here(
                "1 file changed, maybe by this turn",
                "1 file changed +20 −20 · no check seen",
            ),
            &[],
            &["by somebody else after"],
        );
    }
    told.with(
        "Somebody copies what an edit has just changed",
        move || {
            start()
                .edit_at_once(PARSE, &["a"])
                .user(|s| s.world.copy(PARSE, LIB))
                .test(TEST, 0)
                .end()
        },
        here(
            "1 file changed +1 −0, maybe 1 more · `cargo test` passed, but `lib.rs` may have changed since",
            "1 file changed +1 −0 · then `cargo test` passed",
        ),
        &["by somebody else"],
        &[],
    );
    told.with(
        "Somebody copies what a script has just changed",
        move || {
            start()
                .run_without_a_look("python make.py", |run| {
                    run.does(|s| s.world.write(PARSE, "a\n"));
                })
                .user(|s| {
                    // Nobody is quicker than that.
                    s.world.wait(1_001);
                    s.world.copy(PARSE, LIB);
                })
                .test(TEST, 0)
                .end()
        },
        here(
            "2 files changed, maybe by this turn · `cargo test` passed, but 2 files may have changed since",
            "1 file changed +1 −20, maybe 1 more · then `cargo test` passed",
        ),
        &["by somebody else"],
        &[],
    );
    told.story(
        "A project without a commit",
        move || {
            new(false)
                .begin()
                .edit("main.py", &["print(1)"])
                .test("pytest", 0)
                .end()
        },
        "1 file changed +1 −0 · then `pytest` passed",
    );
    told.story(
        "A folder without Git",
        move || {
            blind()
                .edit("a.py", &["x"])
                .test("pytest", 0)
                .run("python make.py", |run| {
                    run.does(|s| s.world.replace("b.py", "y"))
                })
                .end()
        },
        "1 file edited +1 −0 · then `pytest` passed · without Git, nobody sees other changes",
    );
    told.story(
        "The same, and then there's another edit",
        move || blind()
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
        move || {
            start()
                .run("rm src/store.rs", |run| run.does(|s| s.world.delete(store)))
                .test(TEST, 0)
                .end()
        },
        "1 file changed +0 −20 · then `cargo test` passed",
        &["src/store.rs −20  (gone after `rm src/store.rs` ran)"],
        &[],
    );

    // What a review has found.
    told.with(
        "The first look is missing, and the user had changed the file before the turn",
        move || {
            after_the_user()
                .run("sed -i s/a/b/ x", |run| run.does(|s| s.add(LIB, "a")))
                .end()
        },
        "1 file changed, maybe by this turn",
        &["while `sed -i s/a/b/ x` ran, by that or by somebody else"],
        &[],
    );
    told.with(
        "The user comes back after an hour, and the first command makes a file before anybody has looked",
        move || {
            let make = |s: &mut Story<W>| s.world.write("new.txt", "new\n");
            after_an_hour().run("echo new > new.txt", |run| run.does(make)).end()
        },
        "1 file changed +1 −0 · no check seen",
        &["new.txt +1  (new, while `echo new > new.txt` ran)"],
        &["clock"],
    );
    told.story(
        "After that hour, it edits something and tests it",
        move || after_an_hour().edit(PARSE, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "The same, and this turn does nothing to it",
        move || after_the_user().edit(PARSE, &["a"]).test(TEST, 0).end(),
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    let many = &|s: &mut Story<W>| {
        (0..120).for_each(|n| s.world.write(&format!("out{n}.txt"), "x\n"));
    };
    told.with(
        "A command writes many files, and the next turn begins at once",
        move || {
            start()
                .run_without_a_look("python make.py", |run| run.does(many))
                .end_at_once()
        },
        "Nobody could look at what has changed",
        &["Nobody could look at the files at the end"],
        &[],
    );
    told.story(
        "The same after an edit and a test",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .run_without_a_look("python make.py", |run| run.does(many))
                .end_at_once()
        },
        "1 file changed +1 −0 · then `cargo test` passed · some changes may be missing",
    );
    told.with(
        "The last thing was an edit, and that's known",
        move || start().edit(LIB, &["a"]).end_at_once(),
        "1 file changed +1 −0 · no check seen",
        &[],
        &["at the end"],
    );
    told.with(
        "The last thing was a test",
        move || {
            start()
                .edit(LIB, &["a"])
                .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
                .end_at_once()
        },
        "1 file changed +1 −0 · `cargo test` passed, but nobody knows what has changed since",
        &[],
        &["at the end"],
    );
    told.with(
        "A command comes before the first look",
        move || {
            in_a_hurry()
                .run("python make.py", |run| run.does(many))
                .end()
        },
        "Nobody could look at what has changed",
        &["Nobody had looked at the files before `python make.py` ran"],
        &[],
    );
    told.story(
        "A server from an earlier turn still runs",
        move || {
            let mut story = start();
            story.serve("npm run dev").rest().begin_again();
            story.edit(PARSE, &["a"]).test(TEST, 0).end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.with(
        "A test still runs in the background when the turn ends",
        move || start().edit(LIB, &["a"]).serve(TEST).end(),
        "1 file changed +1 −0 · no result of `cargo test` yet",
        &["cargo test: no result yet"],
        &[],
    );
    told.story(
        "It also runs on in the next turn",
        move || {
            let mut story = start();
            story.edit(LIB, &["a"]).serve(TEST).end();
            story.begin_again().edit(PARSE, &["b"]).end()
        },
        "1 file changed +1 −0 · no result of `cargo test` yet",
    );
    told.with(
        "It ends before the turn does",
        move || {
            let mut story = start();
            story.edit(LIB, &["a"]).serve(TEST).end_of(TEST, 0).end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
        &[],
        &["no result"],
    );
    told.story(
        "It has failed before, and the next one still runs",
        move || {
            let mut story = start();
            story.edit(LIB, &["a"]).test(TEST, 101);
            story.edit(LIB, &["b"]).serve(TEST).end()
        },
        "1 file changed +2 −0 · `cargo test` failed, and there's no result of the next run yet",
    );
    told.story(
        "The agent has done nothing else",
        move || start().serve(TEST).end(),
        "Nothing changed · no result of `cargo test` yet",
    );
    told.story(
        "A change only for the test, and `git restore`, before Sepulkit could look",
        move || {
            start()
                .edit(LIB, &["a"])
                .run_without_a_look("python patch.py", |run| run.does(|s| s.add(PARSE, "x")))
                .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
                .run("git restore src/parse.rs", |run| {
                    run.does(|s| s.world.git(Git::Restore(PARSE)));
                })
                .end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but `parse.rs` has changed since",
    );
    told.story(
        "The test runs without the change, and then the change comes back, before Sepulkit could look",
        move || start()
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
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 0)
                .run("python x.py", |run| run.does(|s| s.add(PARSE, "x")))
                .run("python y.py", |run| run.does(|s| s.shorten(PARSE)))
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
        &["with the files as they are now"],
        &[],
    );
    told.story(
        "It fails, and nobody can see how the next run ends",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 101)
                .run(TEST, |run| run.check(TEST, None))
                .end()
        },
        "1 file changed +1 −0 · `cargo test` failed, and how its last run ended isn't known",
    );
    told.with(
        "It runs three times, and two files change after each of them",
        move || {
            let mut story = start();
            for _ in 0..3 {
                story.edit(LIB, &["a"]).test(TEST, 0);
                story.edit(PARSE, &["b"]).edit("README.md", &["c"]);
            }
            let evidence = story.end();
            let since = evidence
                .checks
                .iter()
                .map(|it| it.since.as_ref().unwrap().len());
            assert_eq!(since.collect::<Vec<_>>(), [1, 1, 2]);
            evidence
        },
        "3 files changed +9 −0 · `cargo test` passed, but 2 files have changed since",
        &["Changed since: README.md, parse.rs"],
        &[],
    );
    told.with(
        "Five commands change the same file, one after the other",
        move || {
            let mut story = start();
            for n in ["1", "2", "3", "4", "5"] {
                story.run(&format!("python {n}.py"), |run| {
                    run.does(|s| s.add(PARSE, n))
                });
            }
            story.end()
        },
        "1 file changed +5 −0 · no check seen",
        &["while `python 1.py` ran, then in 3 more steps, then while `python 5.py` ran"],
        &["2.py"],
    );
    told.with(
        "It fails, passes, fails and passes",
        move || {
            start()
                .edit(LIB, &["a"])
                .test(TEST, 101)
                .test(TEST, 0)
                .test(TEST, 101)
                .test(TEST, 0)
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed at the 2nd try",
        &["It had failed 2 times before."],
        &[],
    );
    told.with(
        "The user deletes a file, and then a command makes another one in the same folder",
        move || {
            start()
                .user(|s| s.world.delete(store))
                .run("python make.py", |run| {
                    run.does(|s| s.world.replace("src/made.rs", "x"))
                })
                .end()
        },
        "1 file changed +1 −0, maybe 1 more · no check seen",
        &["while `python make.py` ran, by that or by somebody else"],
        &[],
    );
    told.story(
        "A file is deleted before the test, and then something else happens in that folder",
        move || start()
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
        move || {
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
        move || on_windows().edit(LIB, &["a"]).end(),
        "1 file changed +1 −0 · no check seen",
        &["src/lib.rs +1 −0\n"],
        &["somebody else"],
    );
    told.story(
        "An edit fails, and the next one changes nothing",
        move || {
            let mut story = start();
            story.edit(LIB, &["a"]).failing_edit(LIB);
            let state = story
                .world
                .text(LIB)
                .map(|text| File::on_disk(text.as_bytes()));
            let now = story.now();
            story.add_edit(Edit {
                name: LIB.into(),
                begun: now,
                ended: now,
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
        move || {
            start()
                .edit(LIB, &["a"])
                .run("python make.py; cargo test; rm conftest.py", |run| {
                    run.does(|s| s.world.replace("conftest.py", "x"));
                    run.check(TEST, Some(0));
                    run.does(|s| s.world.delete("conftest.py"));
                })
                .end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but something may have come and gone since",
    );
    let helper = "src/helper.rs";
    told.story(
        "The same in three commands, before Sepulkit could look",
        move || start()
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
        move || start()
            .edit(LIB, &["a"])
            .edit(helper, &["x"])
            .run_without_a_look(TEST, |run| run.check(TEST, Some(0)))
            .run("rm src/helper.rs", |run| run.does(|s| s.world.delete(helper)))
            .end(),
        "1 file changed +1 −0 · `cargo test` passed, but `helper.rs` may have changed since",
    );
    told.with(
        "The test writes a report",
        move || {
            start()
                .edit(LIB, &["a"])
                .run(TEST, |run| {
                    run.check_while(TEST, Some(0), |s| s.world.replace("report.xml", "x"));
                })
                .end()
        },
        "1 file changed +1 −0, maybe 1 more · then `cargo test` passed",
        &["report.xml +1  (new, while `cargo test` ran, by that or by somebody else)"],
        &[],
    );
    told.story(
        "One command makes a file and tests, and the user changes that file while the test runs",
        move || {
            start()
                .run("python make.py; cargo test", |run| {
                    run.does(|s| s.world.replace("src/made.rs", "x\n"));
                    run.check_while(TEST, Some(0), |s| s.add("src/made.rs", "u"));
                })
                .end()
        },
        // Some disks remember when a file with that name was made the first time.
        "1 file changed +2 −0 · `cargo test` passed, but `made.rs` may have changed since|\
         1 file changed +2 −0 · `cargo test` passed, but `made.rs` has changed since",
    );
    // Tests that were there before.
    let (test, other) = ("tests/parse.rs", "tests/store.rs");
    told.with(
        "The agent changes the code and a test",
        move || {
            start()
                .edit(LIB, &["a"])
                .edit_by(None, test, |s| s.shorten(test))
                .test(TEST, 0)
                .end()
        },
        "2 files changed +1 −1 · 1 of them is an existing test · then `cargo test` passed",
        &["tests/parse.rs +0 −1  (existing test)"],
        &[],
    );
    told.with(
        "It only adds tests, and the user changes one",
        move || {
            start()
                .edit(test, &["a"])
                .edit("tests/new.rs", &["a"])
                .edit_by(None, "tests/new.rs", |s| {
                    s.world.replace("tests/new.rs", "b")
                })
                .user(|s| s.shorten(other))
                .end()
        },
        "2 files changed +2 −0 · no check seen",
        &[],
        &["existing"],
    );
    told.with(
        "It changes one test, and deletes the other one",
        move || {
            start()
                .run("cargo fmt", |run| run.does(|s| s.shorten(test)))
                .run("rm tests/store.rs", |run| {
                    run.does(|s| s.world.delete(other))
                })
                .test(TEST, 0)
                .end()
        },
        "2 files changed +0 −21 · both of them are existing tests · then `cargo test` passed",
        &[
            "tests/parse.rs +0 −1  (existing test, while `cargo fmt` ran)",
            "tests/store.rs −20  (existing test, gone after `rm tests/store.rs` ran)",
        ],
        &[],
    );
    told.with(
        "A test gets another name",
        move || {
            let text = start().world.text(test).unwrap();
            let rename = |s: &mut Story<W>| {
                s.world.replace("tests/words.rs", &text);
                s.world.delete(test);
            };
            start()
                .run("git mv tests/parse.rs tests/words.rs", |run| {
                    run.does(rename)
                })
                .end()
        },
        "2 files changed +20 −20 · no check seen",
        &["tests/parse.rs −20  (gone"],
        &["existing"],
    );
    told.with(
        "It changes a test, and there's a lot to say about the checks",
        move || {
            start()
                .edit_by(None, test, |s| s.shorten(test))
                .run(
                    "cargo clippy --workspace --all-targets --all-features; cargo test --workspace",
                    |run| {
                        run.check(
                            "cargo clippy --workspace --all-targets --all-features",
                            Some(0),
                        );
                        run.check("cargo test --workspace --all-features", Some(0));
                    },
                )
                .end()
        },
        "1 file changed +0 −1 · then `cargo test --workspace --all-features` and \
         `cargo clippy --workspace --all-targets --all-features` passed",
        &["(existing test)"],
        &[],
    );

    // What Python leaves behind, in a repository that doesn't ignore it.
    const UNITTEST: &str = "python -m unittest";
    let compile = &|s: &mut Story<W>| {
        let text = format!("compiled at {}", s.world.now().0);
        s.world.replace("src/__pycache__/prices.pyc", &text);
    };
    for is_committed in [false, true] {
        told.with(
            "A test compiles something, and the next one does it again",
            move || {
                let mut story = start();
                for line in ["a", "b"] {
                    story.edit(LIB, &[line]).run(UNITTEST, |run| {
                        run.check_while(UNITTEST, Some(0), |s| compile(s));
                    });
                    if is_committed {
                        story.run("git commit -am x", |run| {
                            run.does(|s| s.world.git(Git::Commit));
                        });
                    }
                }
                story.user(|s| compile(s)).end()
            },
            "1 file changed +2 −0 · then `python -m unittest` passed",
            &[],
            &["pyc"],
        );
    }
    told.story(
        "A script compiles something after the test, in the same command",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("python make.py; cargo test; python src/show.py", |run| {
                    run.check(TEST, Some(0));
                    run.does(|s| compile(s));
                })
                .end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "The agent cleans up after the test, in the same command",
        move || {
            start()
                .edit(LIB, &["a"])
                .run("python -m unittest; rm -rf src/__pycache__", |run| {
                    run.check_while(UNITTEST, Some(0), |s| compile(s));
                    run.does(|s| s.world.delete_folder("src/__pycache__"));
                })
                .end()
        },
        "1 file changed +1 −0 · then `python -m unittest` passed",
    );
    told.story(
        "A report, and then it's changed",
        move || {
            start()
                .edit(LIB, &["a"])
                .run(TEST, |run| {
                    run.check_while(TEST, Some(0), |s| s.world.replace("report.xml", "x"));
                })
                .edit("report.xml", &["y"])
                .end()
        },
        "2 files changed +2 −1 · `cargo test` passed, but `report.xml` has changed since",
    );

    told.run()
}

/// Somebody sets the clock back by an hour in the middle of it. After that, the times of files say nothing any more. Or
/// only one of them is wrong.
pub fn tell_of_the_clock(with_restarts: bool) {
    const HOUR: u64 = 3_600_000;
    let start = &|| {
        let story = Story::new(Fake::new(false), "\n").with_commits();
        match with_restarts {
            true => story.with_restarts().begin(),
            false => story.begin(),
        }
    };
    let set_back = &|story: &mut Story<Fake>| story.world.set_back(HOUR);
    let mut told = Told(Vec::new());
    told.with(
        "Another file changes after the test",
        move || {
            let mut story = start();
            set_back(story.edit(LIB, &["a"]).test(TEST, 0));
            story.edit(PARSE, &["b"]).end()
        },
        "2 files changed +2 −0 · `cargo test` passed, but nobody knows what has changed since",
        &["Somebody has set the clock back"],
        &[],
    );
    told.story(
        "A file is from the future",
        move || {
            let mut story = Story::new(Fake::new(false), "\n");
            story.world.unpack("logo.svg", "<svg/>");
            let mut story = story.with_commits().begin();
            story.edit(LIB, &["a"]).test(TEST, 0).end()
        },
        "1 file changed +1 −0 · then `cargo test` passed",
    );
    told.story(
        "The same file changes once more",
        move || {
            let mut story = start();
            set_back(story.edit(LIB, &["a"]));
            story.edit(LIB, &["b"]).end()
        },
        "1 file changed +2 −0 · no check seen",
    );
    told.story(
        "A command changes another file, and the user does, too",
        move || {
            let mut story = start();
            set_back(story.edit(LIB, &["a"]));
            story.run("python x.py", |run| run.does(|s| s.add(PARSE, "x")));
            story.user(|s| s.add("README.md", "u")).end()
        },
        "1 file changed +1 −0, maybe 2 more · no check seen",
    );
    told.story(
        "It fails before that, and passes after it",
        move || {
            let mut story = start();
            set_back(story.edit(LIB, &["a"]).test(TEST, 101));
            story.test(TEST, 0).end()
        },
        "1 file changed +1 −0 · `cargo test` passed, but nobody knows what has changed since",
    );
    told.story(
        "It passes before that, and fails after it",
        move || {
            let mut story = start();
            set_back(story.edit(LIB, &["a"]).test(TEST, 0));
            story.test(TEST, 101).end()
        },
        "1 file changed +1 −0 · `cargo test` failed, and nobody knows what has changed since",
    );
    told.story(
        "Without Git",
        move || {
            let mut story = start().without_git();
            set_back(story.edit(LIB, &["a"]).test(TEST, 0));
            story.edit(PARSE, &["b"]).end()
        },
        "2 files changed +2 −0 · `cargo test` passed, but nobody knows what has changed since",
    );
    for is_in_a_hurry in [false, true] {
        told.with(
            "In the next turn, all is well again",
            move || {
                let mut story = start();
                set_back(story.serve("npm run dev").edit(LIB, &["a"]));
                story.edit(LIB, &["b"]).end();
                set_back(&mut story);
                match is_in_a_hurry {
                    true => story.begin_without_a_look(),
                    false => story.begin_again(),
                };
                story.edit(PARSE, &["c"]).test(TEST, 0).end()
            },
            "1 file changed +1 −0 · then `cargo test` passed",
            &[],
            &["clock"],
        );
    }
    told.run();
}
