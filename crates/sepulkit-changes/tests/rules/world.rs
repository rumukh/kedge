//! What happens in a project, and what Sepulkit would know about it.

use std::{collections::BTreeSet, fmt::Debug};

use sepulkit_changes::{
    clock::Clock,
    contents::Contents,
    disk::{Problem, Wish},
    log::{self, Begun},
    look::{Commit, Look, Name, Observer, Project},
    rules::{Blind, Check, Command, Edit, Evidence, Place, Undone},
    span::{Span, Wanted},
    state::{File, is_same},
    undo::{Goal, No, decide},
};
use sepulkit_core::{id::PromptId, time::Timestamp};
use sepulkit_tools::Hidden;
use tempfile::TempDir;

/// Long enough for every clock.
pub const STEP: u64 = 30;

/// A project in which something can happen.
pub trait World: Project<Error: Debug> {
    fn wait(&mut self, millis: u64);
    /// Nobody does anything for a long time.
    fn rest(&mut self);
    /// Somebody sets the clock, if that's possible.
    fn set_back(&mut self, _millis: u64) {}
    fn text(&self, name: &str) -> Option<String>;
    fn names(&self) -> Vec<Name>;
    /// Writes into the file that's there.
    fn write(&mut self, name: &str, text: &str);
    /// Puts another file in its place.
    fn replace(&mut self, name: &str, text: &str);
    /// As programs do it.
    fn copy(&mut self, from: &str, to: &str);
    /// On Windows, a copy has the time of the last change of its original.
    fn copies_keep_time(&self) -> bool;
    fn delete(&mut self, name: &str);
    /// With everything that's in there.
    fn delete_folder(&mut self, name: &str);
    fn git(&mut self, what: Git);
    /// The top of the project, with `/`.
    fn top(&self) -> String {
        "/project".into()
    }
    /// Takes something back on the disk, if there's a real one.
    fn undo(&mut self, _wish: &Wish, _hidden: &Hidden) -> Option<Result<Undone, Problem>> {
        None
    }
    /// Fills an empty one. The next one with the same name may get a copy of it.
    fn prepare(&mut self, _name: &'static str, fill: &dyn Fn(&mut Self)) {
        fill(self);
    }
}

/// What was in a file before somebody has taken something back there, as the safety net has it. Its ID comes first.
pub type Saved = (Box<str>, Name, Option<String>);

/// Takes something back as it would happen on a real disk.
pub fn undo<W: World>(
    world: &mut W,
    wish: &Wish,
    saved: &[Saved],
    id: &str,
    at: Timestamp,
) -> Result<Undone, Problem> {
    let now = world.text(wish.name);
    let bytes = now.as_deref().map(str::as_bytes);
    let commits = wish.reports[..=wish.at].iter().rev();
    let commits: BTreeSet<Commit> = commits.map(|it| it.evidence.commit.clone()).collect();
    let in_git = commits.iter().filter_map(|commit| {
        let found = world.in_commit(commit, &[wish.name.into()]);
        found.unwrap().remove(0)?.text
    });
    let in_git: Vec<_> = in_git.collect();
    let mut contents = Contents::default();
    bytes.into_iter().for_each(|bytes| contents.add(bytes));
    for it in wish.reports {
        contents.add_turn(&it.evidence, wish.name);
    }
    for text in &in_git {
        contents.add_from_git(|| Some(text.as_bytes().to_vec()));
    }
    let evidence = &wish.reports[wish.at].evidence;
    let plan = decide(
        evidence,
        wish.name,
        &wish.what,
        wish.is_sure,
        bytes,
        &mut contents,
    );
    let plan = plan.map_err(Problem::No)?;
    let after = match &plan.goal {
        Goal::Content(bytes) => Some(bytes.clone()),
        Goal::Nothing => None,
        Goal::File(file, text) => {
            let wanted = Some(file.clone());
            let is_it = |text: &&String| is_same(&Some(File::on_disk(text.as_bytes())), &wanted);
            let saved = saved.iter().filter(|(_, it, _)| **it == *wish.name);
            let saved = saved.filter_map(|(.., text)| text.as_ref()).find(is_it);
            let saved = saved.map(|text| text.as_bytes().to_vec());
            Some(
                saved
                    .or_else(|| text.clone())
                    .ok_or(Problem::No(No::Unknown))?,
            )
        }
    };
    let after = after.map(|bytes| String::from_utf8(bytes).unwrap());
    match &after {
        Some(text) => world.replace(wish.name, text),
        None => world.delete(wish.name),
    }
    Ok(plan.done(
        id,
        wish.name,
        at,
        [bytes, after.as_deref().map(str::as_bytes)],
    ))
}

pub enum Git<'a> {
    /// Everything.
    Commit,
    /// A commit on top of this one in which these files are different. It stays on the side.
    Branch(&'a [(&'a str, String)]),
    /// Takes over the files of a commit, as a fast-forward merge does.
    GoTo(usize),
    Stash,
    Pop,
    Restore(&'a str),
}

/// A turn, step by step.
pub struct Story<W> {
    pub world: W,
    clock: Clock,
    /// `None` until somebody has sent a prompt.
    span: Option<Span>,
    /// What it's remembered in, if Sepulkit is restarted after each step.
    log: Option<TempDir>,
    has_git: bool,
    end_of_line: &'static str,
    calls: usize,
}

impl<W: World> Story<W> {
    pub fn new(world: W, end_of_line: &'static str) -> Self {
        Self {
            world,
            clock: Clock::default(),
            span: None,
            log: None,
            has_git: true,
            end_of_line,
            calls: 0,
        }
    }

    /// After each step, Sepulkit ends and begins again.
    pub fn with_restarts(mut self) -> Self {
        self.log = Some(TempDir::new().unwrap());
        self
    }

    pub fn span(&mut self) -> &mut Span {
        self.span.as_mut().unwrap()
    }

    fn log(&self) -> Option<log::Place> {
        self.log.as_ref().map(|folder| log::Place {
            path: folder.path().join("log"),
            ..log::Place::default()
        })
    }

    fn restart(&mut self) {
        if let Some(log) = self.log().filter(|log| log.path.exists()) {
            let now = self.now();
            self.span.take().unwrap().close(now);
            self.clock = Clock::default();
            self.span = Some(Span::restore(&log, &|_| true, self.world.now()).unwrap());
        }
    }

    /// The next prompt, before anybody has looked.
    fn prompt(&mut self) {
        let begun = Begun {
            turn: PromptId::new(),
            at: self.now(),
            folder: "/project".into(),
            top: Some("/project".into()),
            blind: Blind::NoRepository,
            after_gap: false,
            came_late: false,
            copies_keep_time: self.world.copies_keep_time(),
        };
        let log = self.log();
        self.span = Some(match self.span.take() {
            Some(before) => before.next(begun, log.as_ref()),
            None => Span::new(begun, Observer::default(), Vec::new(), log.as_ref()),
        });
        self.clock = Clock::default();
        self.restart();
    }

    /// With some files and two commits, the second one of which is on the side.
    pub fn with_commits(mut self) -> Self {
        let end_of_line = self.end_of_line;
        self.world.prepare(end_of_line, &|world| {
            for name in [
                "src/lib.rs",
                "src/parse.rs",
                "src/store.rs",
                "tests/parse.rs",
                "tests/store.rs",
                "README.md",
            ] {
                let lines = (1..=20).map(|n| format!("{name} {n}{end_of_line}"));
                world.write(name, &lines.collect::<String>());
            }
            for name in ["a/template.txt", "b/template.txt"] {
                world.write(name, "the same\n");
            }
            world.write(".gitignore", "target/\n");
            world.git(Git::Commit);
            let next = |name: &str| {
                let text = world.text(name).unwrap().replace("\r\n", "\n");
                format!("from next\n{text}")
            };
            let files = [
                ("src/parse.rs", next("src/parse.rs")),
                ("README.md", next("README.md")),
                ("src/new.rs", "new\n".into()),
            ];
            world.git(Git::Branch(&files));
        });
        self
    }

    pub fn without_git(mut self) -> Self {
        self.has_git = false;
        self
    }

    pub fn wait(&mut self) -> &mut Self {
        self.world.wait(STEP);
        self
    }

    pub fn rest(&mut self) -> &mut Self {
        self.world.rest();
        self
    }

    pub fn now(&mut self) -> Timestamp {
        let now = self.clock.at(self.world.now());
        if let Some(span) = self.span.as_mut().filter(|_| self.clock.was_set_back()) {
            span.clock_was_set_back();
        }
        now
    }

    pub fn look(&mut self) -> &mut Self {
        if self.has_git {
            let Wanted { edited, since } = self.span().wanted();
            let (mut observer, begun) = (self.span().observer.clone(), self.now());
            let look = observer.look(&mut self.world, &edited, since).unwrap();
            let ended = self.now();
            let look = Look {
                begun,
                ended,
                ..look
            };
            self.span().look(look, observer);
            self.wait();
            self.restart();
        }
        self
    }

    pub fn begin(mut self) -> Self {
        self.begin_again();
        self
    }

    /// The next prompt.
    pub fn begin_again(&mut self) -> &mut Self {
        self.wait();
        self.prompt();
        self.look()
    }

    /// The same, but the first look is stopped. So the last one takes its place.
    pub fn begin_without_a_look(&mut self) -> &mut Self {
        self.prompt();
        self.wait()
    }

    /// The name of the next call.
    fn call(&mut self) -> Box<str> {
        self.calls += 1;
        self.calls.to_string().into()
    }

    pub fn add(&mut self, name: &str, line: &str) {
        let text = self.world.text(name).unwrap_or_default();
        self.world
            .replace(name, &format!("{text}{line}{}", self.end_of_line));
    }

    /// Takes the last line away again.
    pub fn shorten(&mut self, name: &str) {
        let text = self.world.text(name).unwrap();
        let end = text.trim_end().rfind('\n').map_or(0, |at| at + 1);
        self.world.replace(name, &text[..end]);
    }

    // What the agent does, or another one.

    pub fn edit(&mut self, name: &str, lines: &[&str]) -> &mut Self {
        self.edit_at_once(name, lines).wait()
    }

    /// Whatever follows comes in the same millisecond.
    pub fn edit_at_once(&mut self, name: &str, lines: &[&str]) -> &mut Self {
        self.edit_at_once_by(None, name, |story| {
            lines.iter().for_each(|line| story.add(name, line));
        })
    }

    pub fn edit_by(
        &mut self,
        by: Option<&str>,
        name: &str,
        change: impl FnOnce(&mut Self),
    ) -> &mut Self {
        self.edit_at_once_by(by, name, change).wait()
    }

    pub fn failing_edit(&mut self, name: &str) -> &mut Self {
        let edit = Edit {
            name: name.into(),
            begun: self.now(),
            ended: self.now(),
            ..Edit::default()
        };
        self.add_edit(edit);
        self.wait()
    }

    pub fn add_edit(&mut self, edit: Edit) {
        let call = self.call();
        self.span().edits(&call, vec![edit]);
        self.restart();
    }

    fn edit_at_once_by(
        &mut self,
        by: Option<&str>,
        name: &str,
        change: impl FnOnce(&mut Self),
    ) -> &mut Self {
        let begun = self.now();
        let state = |story: &Self| {
            let text = story.world.text(name)?;
            // The tool only tells the hash.
            File::on_disk(text.as_bytes()).hash.map(File::with_hash)
        };
        let before = state(self);
        let times = before.as_ref().map(|_| self.world.times(name, false));
        let times = times.unwrap_or_default();
        let old = self.world.text(name).unwrap_or_default();
        change(self);
        let new = self.world.text(name).unwrap_or_default();
        let diff = sepulkit_tools::diff::Diff::new(old.as_bytes(), new.as_bytes());
        let edit = Edit {
            name: name.into(),
            begun,
            ended: self.now(),
            has_worked: true,
            before,
            after: state(self),
            found_at: times.changed,
            found_born: times.born,
            difference: Some(sepulkit_changes::rules::Difference {
                added: diff.added as u64,
                removed: diff.removed as u64,
                text: diff.text.map(Into::into),
            }),
            by: by.map(Into::into),
        };
        match by {
            Some(_) => self.span().others(vec![edit], Vec::new()),
            None => self.add_edit(edit),
        }
        self
    }

    /// Runs a command and looks after it.
    pub fn run(&mut self, text: &str, what: impl FnOnce(&mut Running<W>)) -> &mut Self {
        self.run_without_a_look(text, what);
        self.look()
    }

    /// The next call has stopped the look.
    pub fn run_without_a_look(
        &mut self,
        text: &str,
        what: impl FnOnce(&mut Running<W>),
    ) -> &mut Self {
        let command = Command {
            begun: self.now(),
            call: Some(self.call()),
            ..Command::of_shell(text)
        };
        self.span().command(command.clone());
        self.restart();
        self.wait();
        let mut running = Running {
            story: self,
            command,
        };
        what(&mut running);
        let mut command = running.command;
        self.wait();
        command.ended = Some(self.now());
        self.span().command(command);
        self.restart();
        self
    }

    /// A command that runs on and on in the background.
    pub fn serve(&mut self, text: &str) -> &mut Self {
        let command = Command {
            begun: self.now(),
            goes_on: true,
            call: Some(self.call()),
            ..Command::of_shell(text)
        };
        self.span().command(command);
        self.wait();
        self.look()
    }

    /// The last one that still runs in the background has ended.
    pub fn end_of(&mut self, text: &str, code: i32) -> &mut Self {
        let running = self.span().running();
        let mut command = running.into_iter().rfind(|it| *it.text == *text).unwrap();
        let ended = self.now();
        command.ended = Some(ended);
        command.checks.push(Check {
            name: text.into(),
            is_test: true,
            begun: command.begun,
            ended,
            code: Some(code),
            ..Check::default()
        });
        self.span().command(command);
        self.wait();
        self.look()
    }

    pub fn test(&mut self, name: &str, code: i32) -> &mut Self {
        self.run(name, |run| run.check(name, Some(code)))
    }

    /// Somebody else does something.
    pub fn user(&mut self, what: impl FnOnce(&mut Self)) -> &mut Self {
        what(self);
        self.wait()
    }

    pub fn end(&mut self) -> Evidence {
        self.wait();
        self.look();
        self.end_at_once()
    }

    /// The first call of the next turn has stopped the last look.
    pub fn end_at_once(&mut self) -> Evidence {
        let evidence = self.span().evidence();
        // It's saved in between.
        let saved = serde_json::to_string(&evidence).unwrap();
        serde_json::from_str(&saved).unwrap()
    }
}

/// A command while it runs.
pub struct Running<'a, W> {
    pub story: &'a mut Story<W>,
    command: Command,
}

impl<W: World> Running<'_, W> {
    pub fn does(&mut self, what: impl FnOnce(&mut Story<W>)) {
        what(self.story);
        self.story.wait();
    }

    pub fn check(&mut self, name: &str, code: Option<i32>) {
        self.check_while(name, code, |_| {});
    }

    pub fn check_while(
        &mut self,
        name: &str,
        code: Option<i32>,
        meanwhile: impl FnOnce(&mut Story<W>),
    ) {
        // Whoever writes that down only knows the clock of the computer.
        let begun = self.story.world.now();
        self.story.wait();
        meanwhile(self.story);
        self.story.wait();
        self.command.checks.push(Check {
            name: name.into(),
            is_test: ["test", "pytest"].iter().any(|it| name.contains(it)),
            place: Place::Here,
            begun,
            ended: self.story.world.now(),
            code,
            was_stopped: false,
            tests: None,
            call: None,
        });
        self.story.wait();
    }

    /// Says more about the last check.
    pub fn about(&mut self, more: impl FnOnce(&mut Check)) {
        more(self.command.checks.last_mut().unwrap());
    }
}
