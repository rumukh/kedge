//! What happens in a project, and what Sepulkit would know about it.

use std::{fmt::Debug, path::PathBuf};

use sepulkit_changes::{
    log::Begun,
    look::{Name, Observer, Project},
    rules::{Blind, Check, Command, Edit, Evidence, Place},
    span::{Span, Wanted},
    state::File,
};
use sepulkit_core::{id::PromptId, time::Timestamp};
use sepulkit_tools::checks::About;
use tempfile::TempDir;

/// Long enough for every clock.
pub const STEP: u64 = 30;

/// A project in which something can happen.
pub trait World: Project<Error: Debug> {
    fn wait(&mut self, millis: u64);
    /// Nobody does anything for a long time.
    fn rest(&mut self);
    fn text(&self, name: &str) -> Option<String>;
    fn names(&self) -> Vec<Name>;
    /// Writes into the file that's there.
    fn write(&mut self, name: &str, text: &str);
    /// Puts another file in its place.
    fn replace(&mut self, name: &str, text: &str);
    fn delete(&mut self, name: &str);
    fn git(&mut self, what: Git);
    /// Fills an empty one. The next one with the same name may get a copy of it.
    fn prepare(&mut self, _name: &'static str, fill: &dyn Fn(&mut Self)) {
        fill(self);
    }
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

    fn log(&self) -> Option<PathBuf> {
        self.log.as_ref().map(|folder| folder.path().join("log"))
    }

    fn restart(&mut self) {
        if let Some(log) = self.log().filter(|log| log.exists()) {
            let now = self.now();
            self.span.take().unwrap().close(now);
            self.span = Some(Span::restore(&log, &|_| true, now).unwrap());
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
        };
        let log = self.log();
        self.span = Some(match self.span.take() {
            Some(before) => before.next(begun, log.as_deref()),
            None => Span::new(begun, Observer::default(), Vec::new(), log.as_deref()),
        });
        self.restart();
    }
    /// With some files and two commits, the second one of which is on the side.
    pub fn with_commits(mut self) -> Self {
        let end_of_line = self.end_of_line;
        self.world.prepare(end_of_line, &|world| {
            for name in ["src/lib.rs", "src/parse.rs", "src/store.rs", "README.md"] {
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

    pub fn now(&self) -> Timestamp {
        self.world.now()
    }

    pub fn look(&mut self) -> &mut Self {
        if self.has_git {
            let Wanted { edited, since } = self.span().wanted();
            let mut observer = self.span().observer.clone();
            let look = observer.look(&mut self.world, &edited, since).unwrap();
            self.span().look(look, observer);
            self.wait();
            self.restart();
        }
        self
    }

    pub fn begin(mut self) -> Self {
        self.wait();
        self.prompt();
        self.look();
        self
    }

    /// The next prompt. Its first look is stopped, so the last one takes its place.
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
        self.edit_by(None, name, |story| {
            lines.iter().for_each(|line| story.add(name, line));
        })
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

    pub fn edit_by(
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
        let found_at = before
            .as_ref()
            .and_then(|_| self.world.times(name, false).changed);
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
            found_at,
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
        self.wait()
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
        let about = About::new(text);
        let command = Command {
            name: about.name.into(),
            text: text.into(),
            begun: self.now(),
            brings: about.brings,
            changes_nothing: about.changes_nothing,
            call: Some(self.call()),
            ..Command::default()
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
        let begun = self.story.now();
        self.story.wait();
        meanwhile(self.story);
        self.story.wait();
        self.command.checks.push(Check {
            name: name.into(),
            is_test: ["test", "pytest"].iter().any(|it| name.contains(it)),
            place: Place::Here,
            begun,
            ended: self.story.now(),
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
