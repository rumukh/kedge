//! Everything that somebody has seen since a prompt.
//!
//! A span begins with a prompt and goes on until the next one. So it can have several turns, because a message can steer
//! the agent, and something in the background can wake it up.

use std::{collections::BTreeSet, path::PathBuf};

use sepulkit_core::{id::PromptId, time::Timestamp};

use crate::{
    compare::{Ends, add_ends, compare},
    log::{self, Begun, Entry, Log, Place},
    look::{Learned, Look, Name, Observer, name_of, path_of},
    rules::{Blind, Command, Edit, Evidence, Gap, Piece, Seen, Undone, Who, evidence},
    state::{File, State},
};

pub struct Span {
    pub begun: Begun,
    /// The newest turn in it.
    pub last: PromptId,
    pub observer: Observer,
    seen: Seen,
    /// Sepulkit has ended in the middle of it, so what happened right before that may be missing.
    has_crashed: bool,
    remembered: Remembered,
    /// Of all spans before this one, as long as nobody restarts Sepulkit. After that, a bit more is saved.
    ends: Ends,
}

/// What a restart would know.
enum Remembered {
    /// Nothing, because everything is saved with the session.
    Nothing(Place),
    /// Only when it has begun. The rest follows as soon as the agent does something, because before that, there's nothing
    /// to say.
    Begin(Place),
    All(Log),
    /// It couldn't be written.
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
    pub fn next(mut self, begun: Begun, log: Option<&Place>) -> Self {
        let mut running = self.running();
        for command in &mut running {
            // If somebody has set the clock back since, it only looks later.
            command.begun = command.begun.min(Timestamp(begun.at.0.saturating_sub(1)));
        }
        // What was there the last time is only worth something in the same project, and with the same clock.
        let is_same =
            begun.top.is_some() && self.begun.top == begun.top && !self.seen.clock_was_set_back;
        let only_talked = is_same && !self.has_activity();
        let observer = std::mem::take(&mut self.observer);
        let between = self.seen.between.take().filter(|_| only_talked);
        let ends = std::mem::take(&mut self.ends);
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
        if is_same {
            span.ends = ends;
        }
        span
    }

    /// `observer` knows what the project was like the last time, if somebody has looked at it before.
    pub fn new(
        begun: Begun,
        observer: Observer,
        running: Vec<Command>,
        log: Option<&Place>,
    ) -> Self {
        let mut span = Self::blank(begun);
        span.remembered = log.map_or(Remembered::Never, |it| Remembered::Nothing(it.clone()));
        span.leave_a_mark();
        if let Some(last) = observer.last_look() {
            // Until there's a newer one.
            let old = Look {
                is_old: true,
                ..last
            };
            span.add_look(old, observer);
        }
        running.into_iter().for_each(|it| span.command(it));
        span
    }

    /// The next turn is about the same prompt.
    pub fn goes_on(&mut self, turn: PromptId) {
        self.last = turn;
        self.leave_a_mark();
    }

    /// Without this, the next host would think that an earlier version was at work when the turn began.
    fn leave_a_mark(&mut self) {
        let Remembered::Nothing(place) = &self.remembered else {
            return;
        };
        // As long as that's all there is, nobody would know what has happened in the turns before this one.
        let begun = Entry::Begun(Begun {
            turn: self.last,
            ..self.begun.clone()
        });
        let left = Log::new(place).and_then(|mut log| log.write(&begun));
        left.unwrap_or_else(|problem| complain(&problem));
        self.remembered = Remembered::Begin(place.clone());
    }

    fn blank(begun: Begun) -> Self {
        Self {
            last: begun.turn,
            seen: Seen {
                begun: begun.at,
                blind: begun.blind,
                copies_keep_time: begun.copies_keep_time,
                ..Seen::default()
            },
            begun,
            observer: Observer::default(),
            has_crashed: false,
            remembered: Remembered::Never,
            ends: Ends::default(),
        }
    }

    /// The same as before a restart. Commands that nobody looks after any more have ended by now. `None` if nobody knows
    /// anything.
    pub fn restore(log: &Place, lives: &dyn Fn(&str) -> bool, now: Timestamp) -> Option<Self> {
        let place = log;
        let (mut log, mut entries, is_cut) = Log::open(place).ok()?;
        let is_closed = matches!(entries.last(), Some(Entry::Closed(_)));
        let latest = *entries.iter_mut().flat_map(Entry::times).max()?;
        if latest > now {
            // Somebody has set the clock back. From now on, only the order of all this counts.
            let times = entries.iter_mut().flat_map(Entry::times);
            times.for_each(|at| at.0 = at.0.saturating_sub(latest.0 - now.0));
            entries.push(Entry::ClockWasSetBack);
            log = Log::new(place).ok()?;
            entries.iter().try_for_each(|it| log.write(it)).ok()?;
        }
        let since = latest.min(now);
        let mut entries = entries.into_iter();
        let Some(Entry::Begun(begun)) = entries.next() else {
            return None;
        };
        let mut span = Self::blank(begun);
        for entry in entries {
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
                Entry::Undone(undone) => span.seen.undone.push(undone),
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
        span.remembered = Remembered::All(log);
        let has_crashed = is_cut || !is_closed;
        span.write(|| Entry::Opened {
            at: now,
            since,
            has_crashed,
        });
        // Otherwise, a power cut could take it back to where the last one has closed it. And then it would look as if
        // nothing was missing.
        if let Remembered::All(log) = &span.remembered
            && let Err(problem) = log.sync()
        {
            complain(&problem);
        }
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
        if has_crashed {
            self.has_crashed = true;
            self.seen.absences.push((since, at));
        }
    }

    /// A place for everything that somebody has seen until now.
    fn remember(&mut self) {
        let (Remembered::Nothing(place) | Remembered::Begin(place)) = &self.remembered else {
            return;
        };
        let new = Log::new(place);
        self.remembered = match new.inspect_err(complain) {
            Ok(log) => Remembered::All(log),
            Err(_) => Remembered::Never,
        };
        let mut entries = vec![Entry::Begun(self.begun.clone())];
        // If it was forgotten before, there's more than looks.
        entries.extend(self.seen.commands.iter().cloned().map(Entry::Command));
        entries.extend(self.seen.edits.iter().cloned().map(|edit| Entry::Edits {
            call: Box::default(),
            edits: vec![edit],
        }));
        let absences = self.seen.absences.iter();
        entries.extend(absences.map(|&(since, at)| Entry::Opened {
            at,
            since,
            has_crashed: true,
        }));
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
        entries.extend(self.seen.undone.iter().cloned().map(Entry::Undone));
        let was_set_back = self.seen.clock_was_set_back;
        entries.extend(was_set_back.then_some(Entry::ClockWasSetBack));
        entries.into_iter().for_each(|entry| self.write(|| entry));
    }

    fn write(&mut self, entry: impl FnOnce() -> Entry) {
        let Remembered::All(log) = &mut self.remembered else {
            return;
        };
        if let Err(problem) = log.write(&entry()) {
            complain(&problem);
            // Half of it would be worse than nothing.
            self.forget();
            self.remembered = Remembered::Never;
        }
    }

    /// So the times of files say nothing any more. Everything else still has a later time if it happens later.
    pub fn clock_was_set_back(&mut self) {
        if !self.seen.clock_was_set_back {
            self.seen.clock_was_set_back = true;
            self.write(|| Entry::ClockWasSetBack);
        }
    }

    /// It begins, or there's news about one that's known already.
    pub fn command(&mut self, command: Command) {
        self.remember();
        self.write(|| Entry::Command(command.clone()));
        add(&mut self.seen.commands, command);
    }

    /// A call has ended that was only a command until then, because nobody knew what would come of it.
    pub fn edits(&mut self, call: &str, edits: Vec<Edit>) {
        self.remember();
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

    /// Somebody has taken back what the agent had done in a file, or has put it back again. `first` is the first one of the
    /// turns that it was about. If it was the agent itself, the edit says so.
    pub fn has_undone(&mut self, first: PromptId, edit: Edit, undone: Undone) {
        let is_within = first == self.begun.turn;
        if !is_within && edit.by.is_none() {
            return self.others(vec![edit], Vec::new());
        }
        // If everything was saved already, it only matters if the agent goes on. So nobody has to remember it before that.
        self.write(|| Entry::Edits {
            call: Box::default(),
            edits: vec![edit.clone()],
        });
        self.seen.edits.push(edit);
        if is_within {
            let undone = Undone {
                is_within,
                ..undone
            };
            self.write(|| Entry::Undone(undone.clone()));
            self.seen.undone.push(undone);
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
        let undone = self.seen.undone.iter_mut();
        undone.for_each(|undone| rename(&mut undone.name));
        self.begun.top = Some(top);
    }

    /// Nobody can look, and that's why. Returns whether that's news.
    pub fn is_blind(&mut self, why: Blind) -> bool {
        let is_news = self.seen.blind != why;
        if is_news {
            self.write(|| Entry::Blind(why));
            self.seen.blind = why;
        }
        is_news
    }

    /// Somebody has looked, and `observer` knows what the project is like now.
    pub fn look(&mut self, look: Look, observer: Observer) {
        let learned = match self.remembered {
            Remembered::All(_) => observer.learned(&self.observer),
            _ => Learned::default(),
        };
        self.write(|| Entry::Look(look.clone(), learned));
        self.add_look(look, observer);
    }

    fn add_look(&mut self, look: Look, observer: Observer) {
        self.observer = observer;
        let has_begun = !self.seen.edits.is_empty() || self.foreground().next().is_some();
        if has_begun || look.is_old || self.has_crashed || self.begun.came_late {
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
            commit: look.commit,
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

    /// Whether nobody has looked since a command that may have changed something. What an edit has done is known anyway.
    fn misses_the_end(&self) -> bool {
        let last = self.seen.looks.last().filter(|look| !look.is_old);
        let is_unseen = |ended: Timestamp| last.is_none_or(|last| last.begun < ended);
        let commands = self.seen.commands.iter().filter(|it| !it.changes_nothing);
        commands.filter_map(|it| it.ended).any(is_unseen)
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
        compare(&mut evidence, &self.seen, &self.ends);
        let misses_the_end = evidence.blind.is_none() && self.misses_the_end();
        let gaps = [
            self.begun.came_late.then_some(Gap::Start),
            self.has_crashed.then_some(Gap::Restart),
            misses_the_end.then_some(Gap::End),
        ];
        evidence.gaps.extend(gaps.into_iter().flatten());
        evidence
    }

    /// What follows from it is on its way to the disk. So later ones don't have to save the same once more.
    pub fn is_reported(&mut self, evidence: &Evidence) {
        add_ends(&mut self.ends, evidence);
    }

    /// Somebody else goes on with it later, and nothing is missing.
    pub fn close(mut self, now: Timestamp) {
        if let Remembered::Begin(_) = self.remembered {
            self.remember();
        }
        self.write(|| Entry::Closed(now));
    }

    /// Nobody will need it after a restart, because all of it is saved with the session. If the agent goes on with it after
    /// all, it comes back.
    pub fn forget(&mut self) {
        let place = match &self.remembered {
            Remembered::Begin(place) => place,
            Remembered::All(log) => log.place(),
            Remembered::Nothing(_) | Remembered::Never => return,
        };
        let place = place.clone();
        log::remove(&place.path);
        self.remembered = Remembered::Nothing(place);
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
