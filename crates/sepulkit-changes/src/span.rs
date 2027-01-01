//! Everything that somebody has seen since a prompt.
//!
//! A span begins with a prompt and goes on until the next one. So it can have several turns, because a message can steer
//! the agent, and something in the background can wake it up.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use sepulkit_core::{id::PromptId, time::Timestamp};

use crate::{
    compare::compare,
    log::{Begun, Entry, Log},
    look::{Learned, Look, Name, Observer, name_of, path_of},
    rules::{Blind, Command, Edit, Evidence, Gap, Piece, Seen, Who, evidence},
    state::{File, State},
};

/// If the clock goes back by more than this, somebody has set it. In milliseconds.
const SET_BACK: u64 = 1_000;

pub struct Span {
    pub begun: Begun,
    /// The newest turn in it.
    pub last: PromptId,
    pub observer: Observer,
    seen: Seen,
    /// The latest time that somebody has seen.
    latest: Timestamp,
    /// Sepulkit has ended in the middle of it, so what happened right before that may be missing.
    has_crashed: bool,
    remembered: Remembered,
}

/// What a restart would know.
enum Remembered {
    /// It will be there as soon as the agent does something. Before that, there's nothing to say.
    Later(PathBuf),
    There(Log),
    /// It couldn't be written, or nobody needs it. Then a restart knows nothing.
    Never,
}

/// What the next look has to find out.
#[derive(Debug, Default, PartialEq)]
pub struct Wanted {
    /// Files that somebody has edited since the last one.
    pub edited: BTreeSet<Name>,
    /// When the first check began that's over since then.
    pub since: Option<Timestamp>,
}

impl Span {
    /// The next prompt has come. What's known about the project comes along, and so do commands that still run.
    pub fn next(mut self, begun: Begun, log: Option<&Path>) -> Self {
        let running = self.running();
        // What was there the last time is only worth something in the same project.
        let is_same = begun.top.is_some() && self.begun.top == begun.top;
        let only_talked = is_same && !self.has_activity();
        let observer = std::mem::take(&mut self.observer);
        let between = self.seen.between.take().filter(|_| only_talked);
        let has_looked = observer.last_look().is_some();
        let after_gap = only_talked && has_looked && between.is_none();
        self.forget();
        let begun = Begun { after_gap, ..begun };
        let observer = if is_same {
            observer
        } else {
            Observer::default()
        };
        let mut span = Self::new(begun, observer, running, log);
        span.seen.between = between;
        span
    }

    /// `observer` knows what the project was like the last time, if somebody has looked at it before.
    pub fn new(
        begun: Begun,
        observer: Observer,
        running: Vec<Command>,
        log: Option<&Path>,
    ) -> Self {
        let mut span = Self::blank(begun);
        span.remembered = log.map_or(Remembered::Never, |it| Remembered::Later(it.into()));
        if let Some(last) = observer.last_look() {
            // Until there's a newer one. Its time is from before this, and that says nothing about the clock.
            let old = Look {
                is_old: true,
                ..last
            };
            span.add_look(old, observer);
        }
        running.into_iter().for_each(|it| span.command(it));
        span
    }

    fn blank(begun: Begun) -> Self {
        Self {
            last: begun.turn,
            latest: begun.at,
            seen: Seen {
                begun: begun.at,
                blind: begun.blind,
                ..Seen::default()
            },
            begun,
            observer: Observer::default(),
            has_crashed: false,
            remembered: Remembered::Never,
        }
    }

    /// The same as before a restart. Commands that nobody looks after any more have ended by now. `None` if nobody knows
    /// anything.
    pub fn restore(log: &Path, lives: &dyn Fn(&str) -> bool, now: Timestamp) -> Option<Self> {
        let (log, entries, is_cut) = Log::open(log).ok()?;
        let is_closed = matches!(entries.last(), Some(Entry::Closed(_)));
        let mut entries = entries.into_iter();
        let Some(Entry::Begun(begun)) = entries.next() else {
            return None;
        };
        let mut span = Self::blank(begun);
        for entry in entries {
            span.latest = span.latest.max(time_of(&entry));
            match entry {
                Entry::Begun(_) | Entry::Closed(_) => {}
                Entry::Command(command) => add(&mut span.seen.commands, command),
                Entry::Edits { call, edits } => span.add_edits(&call, edits),
                Entry::Look(look, learned) => {
                    let mut observer = std::mem::take(&mut span.observer);
                    observer.learn(learned, &look);
                    span.add_look(look, observer);
                }
                Entry::OtherEdit(edit) => span.seen.other_edits.push(edit),
                Entry::OtherCommand(command) => add(&mut span.seen.other_commands, command),
                Entry::ClockWasSetBack => span.seen.clock_was_set_back = true,
                Entry::Found(top) => span.move_to(top),
                Entry::Blind(why) => span.seen.blind = why,
                Entry::Opened {
                    at,
                    since,
                    has_crashed,
                } => span.reopen(since, at, has_crashed),
            }
        }
        span.remembered = Remembered::There(log);
        let (since, has_crashed) = (span.latest, is_cut || !is_closed);
        span.write(|| Entry::Opened {
            at: now,
            since,
            has_crashed,
        });
        span.reopen(since, now, has_crashed);
        let is_lost = |it: &&Command| it.ended.is_none() && !it.call.as_deref().is_some_and(lives);
        let lost: Vec<Command> = span.seen.commands.iter().filter(is_lost).cloned().collect();
        for command in lost {
            span.command(Command {
                ended: Some(now),
                ..command
            });
        }
        // Nobody will say any more how these have ended.
        for command in &mut span.seen.other_commands {
            command.ended.get_or_insert(now);
        }
        Some(span)
    }

    fn reopen(&mut self, since: Timestamp, at: Timestamp, has_crashed: bool) {
        self.latest = self.latest.max(at);
        if has_crashed {
            self.has_crashed = true;
            self.seen.absences.push((since, at));
        }
    }

    /// A place for everything that somebody has seen until now.
    fn remember(&mut self) {
        let Remembered::Later(path) = &self.remembered else {
            return;
        };
        let new = Log::new(path);
        self.remembered = match new.inspect_err(complain) {
            Ok(log) => Remembered::There(log),
            Err(_) => Remembered::Never,
        };
        let mut entries = vec![Entry::Begun(self.begun.clone())];
        // Only the last one of them has to say what the project was like.
        let looks = self.seen.looks.iter().cloned();
        entries.extend(looks.map(|look| Entry::Look(look, Learned::default())));
        if let Some(Entry::Look(_, learned)) = entries.last_mut() {
            *learned = self.observer.learned(&Observer::default());
        }
        let edits = self.seen.other_edits.iter().cloned();
        entries.extend(edits.map(Entry::OtherEdit));
        let commands = self.seen.other_commands.iter().cloned();
        entries.extend(commands.map(Entry::OtherCommand));
        let was_set_back = self.seen.clock_was_set_back;
        entries.extend(was_set_back.then_some(Entry::ClockWasSetBack));
        entries.into_iter().for_each(|entry| self.write(|| entry));
    }

    fn write(&mut self, entry: impl FnOnce() -> Entry) {
        let Remembered::There(log) = &mut self.remembered else {
            return;
        };
        if let Err(problem) = log.write(&entry()) {
            complain(&problem);
            // Half of it would be worse than nothing.
            self.forget();
        }
    }

    /// Everything that happens comes with a time. Somebody can set the clock, and then nobody knows what came first.
    fn note_time(&mut self, now: Timestamp) {
        if now.0 + SET_BACK < self.latest.0 && !self.seen.clock_was_set_back {
            self.seen.clock_was_set_back = true;
            self.write(|| Entry::ClockWasSetBack);
        }
        self.latest = self.latest.max(now);
    }

    /// It begins, or there's news about one that's known already.
    pub fn command(&mut self, command: Command) {
        self.remember();
        self.note_time(command.ended.unwrap_or(command.begun));
        self.write(|| Entry::Command(command.clone()));
        add(&mut self.seen.commands, command);
    }

    /// A call has ended that was only a command until then, because nobody knew what would come of it.
    pub fn edits(&mut self, call: &str, edits: Vec<Edit>) {
        self.remember();
        edits.iter().for_each(|edit| self.note_time(edit.ended));
        self.write(|| Entry::Edits {
            call: call.into(),
            edits: edits.clone(),
        });
        self.add_edits(call, edits);
    }

    fn add_edits(&mut self, call: &str, edits: Vec<Edit>) {
        self.seen
            .commands
            .retain(|it| it.call.as_deref() != Some(call));
        self.seen.edits.extend(edits);
    }

    /// What other agents have done at the same time. A command can come more than once, as one of this agent.
    pub fn others(&mut self, edits: Vec<Edit>, commands: Vec<Command>) {
        for edit in edits {
            self.write(|| Entry::OtherEdit(edit.clone()));
            self.seen.other_edits.push(edit);
        }
        for command in commands {
            self.write(|| Entry::OtherCommand(command.clone()));
            add(&mut self.seen.other_commands, command);
        }
    }

    /// Until now, nobody could look, and now there's Git.
    pub fn found(&mut self, top: PathBuf) {
        self.write(|| Entry::Found(top.clone()));
        self.move_to(top);
    }

    fn move_to(&mut self, top: PathBuf) {
        let folder = self.begun.base().to_owned();
        let rename = |name: &mut Name| *name = name_of(&path_of(name, &folder), &top);
        let edits = self.seen.edits.iter_mut();
        edits
            .chain(&mut self.seen.other_edits)
            .for_each(|edit| rename(&mut edit.name));
        self.begun.top = Some(top);
    }

    /// Nobody can look, and that's why.
    pub fn is_blind(&mut self, why: Blind) {
        if self.seen.blind != why {
            self.write(|| Entry::Blind(why));
            self.seen.blind = why;
        }
    }

    /// Something from before this was lost, although nobody knows what.
    pub fn has_lost_something(&mut self) {
        self.has_crashed = true;
    }

    /// Somebody has looked, and `observer` knows what the project is like now.
    pub fn look(&mut self, look: Look, observer: Observer) {
        self.note_time(look.begun);
        let learned = match self.remembered {
            Remembered::There(_) => observer.learned(&self.observer),
            _ => Learned::default(),
        };
        self.write(|| Entry::Look(look.clone(), learned));
        self.add_look(look, observer);
    }

    fn add_look(&mut self, look: Look, observer: Observer) {
        self.observer = observer;
        let has_begun = !self.seen.edits.is_empty() || self.foreground().next().is_some();
        if has_begun || look.is_old || self.has_crashed {
            self.seen.looks.push(look);
            return;
        }
        // Nothing of the agent has happened yet, so whatever is different now has nothing to do with it. After a crash,
        // nobody knows that.
        if !self.seen.looks.is_empty() {
            let between = self.seen.between.get_or_insert_default();
            for (name, change) in look.changes {
                let known = between.entry(name).or_insert_with(|| Piece {
                    who: Who::Between,
                    before: without_text(change.before),
                    after: None,
                    at: None,
                    differences: Vec::new(),
                });
                (known.after, known.at) = (without_text(change.after), change.at);
            }
        }
        self.seen.looks = vec![Look {
            begun: look.begun,
            ended: look.ended,
            ..Look::default()
        }];
    }

    /// Commands that somebody waits for, or has waited for.
    fn foreground(&self) -> impl Iterator<Item = &Command> {
        self.seen.commands.iter().filter(|it| !it.goes_on)
    }

    pub fn wanted(&self) -> Wanted {
        let last = self.seen.looks.iter().rfind(|look| !look.is_old);
        let is_new = |at: Timestamp| last.is_none_or(|last| at >= last.begun);
        let edits = self.seen.edits.iter().chain(&self.seen.other_edits);
        let edited = edits.filter(|it| it.has_worked && is_new(it.ended));
        let checks = self.seen.commands.iter().flat_map(|it| &it.checks);
        let over = checks.filter(|check| is_new(check.ended));
        Wanted {
            edited: edited.map(|it| it.name.clone()).collect(),
            since: over.map(|check| check.begun).min(),
        }
    }

    /// Whether the agent has done something since the prompt. What still runs from before that doesn't count.
    fn has_activity(&self) -> bool {
        let is_new = |command: &Command| command.begun >= self.begun.at;
        !self.seen.edits.is_empty() || self.seen.commands.iter().any(is_new)
    }

    /// Whether somebody has looked since the last thing that the agent has done.
    pub fn is_up_to_date(&self) -> bool {
        let edits = self.seen.edits.iter().map(|it| it.ended);
        let commands = self.seen.commands.iter().filter_map(|it| it.ended);
        let Some(last) = edits.chain(commands).max() else {
            return true;
        };
        let looks = &self.seen.looks;
        looks
            .last()
            .is_some_and(|look| look.begun >= last && !look.is_old)
    }

    /// Those that go on after their calls, and haven't ended.
    pub fn running(&self) -> Vec<Command> {
        let all = self.seen.commands.iter();
        all.filter(|it| it.goes_on && it.ended.is_none())
            .cloned()
            .collect()
    }

    pub fn find_command(&self, call: &str) -> Option<&Command> {
        let mut all = self.seen.commands.iter();
        all.rfind(|it| it.call.as_deref() == Some(call))
    }

    /// What follows from all of that. This takes some time if many files have changed.
    pub fn evidence(&self) -> Evidence {
        let mut evidence = evidence(&self.seen);
        evidence.between = evidence.between.filter(|_| !self.begun.after_gap);
        compare(&mut evidence, &self.seen);
        let is_late = evidence.blind.is_none() && !self.is_up_to_date();
        let gaps = [
            self.has_crashed.then_some(Gap::Restart),
            is_late.then_some(Gap::End),
        ];
        evidence.gaps.extend(gaps.into_iter().flatten());
        evidence
    }

    /// Somebody else goes on with it later, and nothing is missing.
    pub fn close(mut self, now: Timestamp) {
        self.write(|| Entry::Closed(now));
    }

    /// Nobody will need it after a restart.
    pub fn forget(&mut self) {
        if let Remembered::There(log) = std::mem::replace(&mut self.remembered, Remembered::Never) {
            log.remove();
        }
    }

    /// For tests.
    pub fn seen(&self) -> &Seen {
        &self.seen
    }
}

fn complain(problem: &std::io::Error) {
    tracing::warn!(%problem, "nobody will know what was seen in this turn after a crash");
}

/// Nobody compares it.
fn without_text(state: State) -> State {
    state.map(|file| File { text: None, ..file })
}

/// A command, or news about one that's there already.
fn add(all: &mut Vec<Command>, command: Command) {
    let mut known = all.iter_mut();
    match known.rfind(|it| it.call.is_some() && it.call == command.call) {
        Some(known) => *known = command,
        None => all.push(command),
    }
}

/// The latest time in there.
fn time_of(entry: &Entry) -> Timestamp {
    match entry {
        Entry::Begun(begun) => begun.at,
        Entry::Command(it) | Entry::OtherCommand(it) => it.ended.unwrap_or(it.begun),
        Entry::Edits { edits, .. } => edits.iter().map(|it| it.ended).max().unwrap_or_default(),
        Entry::OtherEdit(edit) => edit.ended,
        Entry::Look(look, _) => look.ended,
        Entry::ClockWasSetBack | Entry::Found(_) | Entry::Blind(_) => Timestamp::default(),
        Entry::Closed(at) | Entry::Opened { at, .. } => *at,
    }
}
