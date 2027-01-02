//! What people see of it if somebody has taken something back.

use sepulkit_changes::{
    disk::{Problem, Wish},
    report::Report,
    rules::{Evidence, Known, Spot, together},
    undo::What,
    words,
};
use sepulkit_core::{id::PromptId, time::Timestamp};

use crate::{
    fake::Fake,
    stories::show,
    world::{Saved, Story, World, undo},
};

const LIB: &str = "src/lib.rs";
const PARSE: &str = "src/parse.rs";

/// A turn that's over, and the project after it.
struct After {
    world: Fake,
    evidence: Evidence,
    saved: Vec<Saved>,
}

impl After {
    fn new(story: impl FnOnce(&mut Story<Fake>)) -> Self {
        let mut it = Story::new(Fake::new(false), "\n").with_commits().begin();
        story(&mut it);
        let evidence = it.end();
        Self {
            evidence,
            world: it.world,
            saved: Vec::new(),
        }
    }

    /// Returns what people hear.
    fn undo(&mut self, name: &str, what: What) -> String {
        let report = Report {
            evidence: self.evidence.clone(),
            ..Report::default()
        };
        let wish = Wish {
            reports: &[report],
            at: 0,
            name,
            what,
            is_sure: false,
            session: String::new(),
            command: String::new(),
        };
        let (id, before) = (self.saved.len().to_string(), self.world.text(name));
        match undo(&mut self.world, &wish, &self.saved, &id, Timestamp(1)) {
            Ok(done) => {
                self.saved.push((id.into(), name.into(), before));
                self.evidence.undone.push(done.clone());
                words::done(&self.evidence, &done, false)
            }
            Err(Problem::No(why)) => words::why_not(&self.evidence, name, &why),
            Err(Problem::Failed(why)) => panic!("{why}"),
        }
    }

    fn line(&self) -> String {
        show(&self.evidence).0
    }

    fn list(&self) -> String {
        show(&self.evidence).1
    }
}

fn add_above(story: &mut Story<Fake>, name: &str) {
    story.edit_by(None, name, |story| {
        let text = story.world.text(name).unwrap();
        story.world.replace(name, &format!("above\n{text}"));
    });
}

#[test]
fn the_line_says_what_was_taken_back() {
    let mut after = After::new(|story| {
        story.edit(LIB, &["below"]).edit(PARSE, &["b"]);
        add_above(story, LIB);
        story.test("cargo test", 0);
    });
    let (line, list) = (after.line(), after.list());
    assert_eq!(line, "2 files changed +3 −0 · then `cargo test` passed");

    // Only the first one of two changes.
    let first = What::Spot(Spot {
        difference: 0,
        head: "@@ -1,3 +1,4 @@".into(),
    });
    assert_eq!(
        after.undo(LIB, first.clone()),
        "Took back one change in `lib.rs`."
    );
    assert_eq!(after.undo(LIB, first), "That's done already.");
    assert_eq!(
        after.line(),
        "2 files changed +3 −0 · a part of `lib.rs` was taken back · `cargo test` passed, but `lib.rs` has changed \
         since"
    );
    assert!(
        after
            .list()
            .contains("lib.rs +2 −0  (a part was taken back)")
    );

    // And then the rest.
    let all = "Took back everything that this turn had changed in `lib.rs`.";
    assert_eq!(after.undo(LIB, What::File), all);
    assert_eq!(
        after.line(),
        "2 files changed +3 −0 · `lib.rs` was taken back · `cargo test` passed, but `lib.rs` has changed since"
    );
    after.undo(PARSE, What::File);
    assert_eq!(
        after.line(),
        "2 files changed +3 −0 · `lib.rs` and `parse.rs` were taken back · `cargo test` passed, but 2 files have \
         changed since"
    );
    for id in ["2", "0", "1"] {
        let name = if id == "2" { PARSE } else { LIB };
        let said = after.undo(name, What::Undone(id.into()));
        assert!(
            said.starts_with("Put back what was taken back in"),
            "{said}"
        );
    }
    assert_eq!((after.line(), after.list()), (line, list));
}

#[test]
fn people_hear_why_something_stays() {
    let mut after = After::new(|story| {
        story.edit(LIB, &["below"]).edit("new.rs", &["new"]);
        story.run("rm README.md; sed", |run| {
            run.does(|story| {
                story.world.delete("README.md");
                story.add(PARSE, "b");
            });
        });
        story.user(|story| story.add("tests/store.rs", "u"));
    });
    assert_eq!(
        after.undo("new.rs", What::File),
        "Took back `new.rs`. It was new, so it's gone now."
    );
    assert_eq!(
        after.undo("new.rs", What::Undone("0".into())),
        "`new.rs` is back."
    );
    let asks = after.undo("README.md", What::File);
    assert!(
        asks.starts_with("`README.md` has changed while `rm README.md; sed` ran, or just before"),
        "{asks}"
    );
    let not_certain = after.undo("tests/store.rs", What::File);
    assert!(
        not_certain.starts_with("It isn't certain that the agent has changed `store.rs`"),
        "{not_certain}"
    );
    let text = after.world.text(LIB).unwrap();
    after.world.write(LIB, &text.replace("below\n", "below!\n"));
    assert_eq!(
        after.undo(LIB, What::File),
        "Somebody has changed `lib.rs` in line 21 since. So this can't be taken back without that."
    );
    after.world.delete(LIB);
    assert_eq!(
        after.undo(LIB, What::File),
        "`lib.rs` isn't there any more."
    );
    after.world.write(LIB, &text.replace("below\n", ""));
    assert_eq!(
        after.undo(LIB, What::File),
        "`lib.rs` is already as it was before the agent changed it."
    );
}

/// The list of a whole session is about what's left of all its turns.
#[test]
fn a_session_only_has_what_is_left() {
    let mut after = After::new(|story| {
        story.edit(LIB, &["below"]).edit(PARSE, &["b"]);
        add_above(story, LIB);
    });
    let turn = PromptId::new();
    after.undo(PARSE, What::File);
    let first = What::Spot(Spot {
        difference: 0,
        head: "@@ -1,3 +1,4 @@".into(),
    });
    after.undo(LIB, first);
    for it in &mut after.evidence.undone {
        it.since = Some(turn);
    }
    let all = together(vec![Known {
        turns: vec![turn],
        evidence: after.evidence,
    }]);
    let (line, list) = show(&all);
    assert_eq!(line, "1 file changed +1 −0 · no check seen");
    assert!(
        list.contains("lib.rs +1 −0\n") && !list.contains("parse.rs"),
        "{list}"
    );
}

/// Also if the user has been at the same file in between. Then nobody can say what its differences come to, but what was
/// taken back still doesn't count.
#[test]
fn nothing_counts_twice_because_of_the_user() {
    let mut after = After::new(|story| {
        story.edit(LIB, &["below"]);
        add_above(story, LIB);
    });
    let turn = PromptId::new();
    let text = after.world.text(LIB).unwrap();
    let changed = text.replace("lib.rs 9\n", "lib.rs nine\n");
    after.world.write(LIB, &changed);
    let session = |after: &After| {
        let mut evidence = after.evidence.clone();
        for it in &mut evidence.undone {
            it.since = Some(turn);
        }
        let turns = vec![turn];
        together(vec![Known { turns, evidence }])
    };
    let line = |all: &Evidence| show(all).0;
    let first = What::Spot(Spot {
        difference: 0,
        head: "@@ -1,3 +1,4 @@".into(),
    });
    after.undo(LIB, first);
    let all = session(&after);
    let one = "1 file changed +1 −0 · no check seen";
    assert_eq!(line(&all), one);
    let left = all.files[LIB][0].differences[0].text.as_deref().unwrap();
    // It had been one line further down before.
    let head = "@@ -18,3 +18,4 @@\n";
    assert!(
        left.starts_with(head) && left.ends_with("+below\n"),
        "{left}"
    );
    after.undo(LIB, What::File);
    assert_eq!(line(&session(&after)), "");
    after.undo(LIB, What::Undone("1".into()));
    assert_eq!(line(&session(&after)), one);
    after.undo(LIB, What::Undone("0".into()));
    let both = "1 file changed +2 −0 · no check seen";
    assert_eq!(line(&session(&after)), both);
}
