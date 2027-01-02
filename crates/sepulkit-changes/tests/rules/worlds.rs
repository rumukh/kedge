//! Random worlds. An agent, another one and the user change the same small project at any moment, also while Sepulkit
//! looks at it, and it doesn't always get to that. What the rules claim is compared with what has really happened.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
};

use sepulkit_changes::{
    back::sections,
    clock::Clock,
    log::{Begun, Place},
    look::{BLUR, Commit, Look, Name, Observer, OnDisk, Project, Status, Times, Written},
    report::Report,
    rules::{
        Blind, Check, Command, Difference, Edit, Evidence, Known, Piece, Seen, Spot, Undone, Who,
        evidence, together,
    },
    span::{Span, Wanted},
    state::{File, State, is_same},
    undo::{Back, No, What, back},
};
use sepulkit_core::{id::PromptId, time::Timestamp};
use sepulkit_link::changes::ChangedFile;
use sepulkit_tools::{Hidden, INSTEAD, diff::Diff};
use serde::Serialize;
use tempfile::TempDir;

use crate::{
    fake::is_compiled,
    world::{Git, STEP, Saved, World},
};

mod undo;
use undo::{list, touches};

/// In some worlds, the files have these keys of the user in them.
const KEYS: [&str; 2] = [
    "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWz",
    "sk-or-v1-5f0d93c1a7e24b86d8f31c09e5b7a2466cd1f08e3a9b7452",
];

fn log_in(folder: &TempDir, hidden: &Hidden) -> Place {
    Place {
        path: folder.path().join("log"),
        hidden: hidden.clone(),
    }
}
/// SplitMix64. The same seed always gives the same world.
pub struct Dice(u64);

impl Dice {
    /// The state moves on by the same number each time. So it can't start with a multiple of that, or the next seed
    /// would give the same numbers, only one later.
    pub fn new(seed: u64) -> Self {
        let mut dice = Self(seed);
        Self(dice.next())
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut number = self.0;
        number = (number ^ (number >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        number = (number ^ (number >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        number ^ (number >> 31)
    }

    pub fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// How often something has come out in some way.
pub type Tally = BTreeMap<String, usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Actor {
    Agent,
    Git,
    Other,
    User,
    /// Somebody takes back what the agent has done, or puts it back again.
    Undo,
}

/// What has really happened.
#[derive(Clone, Debug)]
struct Happened {
    who: Actor,
    name: Name,
    before: Option<String>,
    after: Option<String>,
    at: Timestamp,
}

type Files = BTreeMap<Name, String>;

pub struct Random<W> {
    world: W,
    /// All times are from this one, apart from those of files and checks.
    clock: Clock,
    /// Somebody may set the one of the computer.
    may_be_set: bool,
    dice: Dice,
    /// [`KEYS`], if this world has them.
    hidden: Hidden,
    /// What was copied, and where.
    copied: BTreeSet<(Name, String)>,
    log: Vec<Happened>,
    /// What agents have really done.
    seen: Seen,
    /// What Sepulkit knows about it.
    span: Span,
    /// What it's remembered in, if Sepulkit ends now and then.
    remembered: Option<TempDir>,
    /// So much of that survives a power cut.
    safe: usize,
    restarts: usize,
    /// What was found out about the turns before this one, and when each of them began, when nobody had looked any more
    /// at its first look, and when it ended.
    turns: Vec<Known>,
    times: Vec<[Timestamp; 3]>,
    /// The ID of each of them. If something has woken the agent up after its end, that's the ID of the first part.
    firsts: Vec<PromptId>,
    /// When the last turn has ended.
    ended: Timestamp,
    /// What was in files before somebody has taken something back there, as the safety net has it.
    kept: Vec<Saved>,
    /// When each look has begun and ended.
    looks: Vec<(Timestamp, Timestamp)>,
    /// When the first look was.
    first_look: (Timestamp, Timestamp),
    /// The same for all turns together.
    start: (Timestamp, Timestamp),
    /// There was no time for one before the agent began with something.
    starts_late: bool,
    calls: usize,
    /// Files that somebody has only saved once more.
    saved_again: BTreeSet<(Actor, Name)>,
    /// The files as they were when each check began.
    at_check: Vec<(Timestamp, Files)>,
    count: usize,
}

const NAMES: [&str; 6] = [
    "a.txt",
    "b.txt",
    "src/c.txt",
    "src/d.txt",
    "src/deep/e.txt",
    "docs/f.txt",
];

impl<W: World> Random<W> {
    /// `crashes`: Sepulkit ends now and then, and not always in an orderly way.
    pub fn new(seed: u64, world: W, crashes: bool) -> Self {
        let hidden = Hidden::default();
        let keys = KEYS.iter().filter(|_| seed.is_multiple_of(4));
        keys.for_each(|key| hidden.add(key));
        let remembered = crashes.then(|| TempDir::new().unwrap());
        let log = remembered.as_ref().map(|it| log_in(it, &hidden));
        let begun = Begun {
            turn: PromptId::new(),
            at: world.now(),
            folder: "/project".into(),
            top: Some("/project".into()),
            blind: Blind::NoRepository,
            after_gap: false,
            came_late: false,
            copies_keep_time: world.copies_keep_time(),
        };
        let mut this = Self {
            world,
            clock: Clock::default(),
            may_be_set: !crashes,
            dice: Dice::new(seed),
            hidden,
            copied: BTreeSet::new(),
            log: Vec::new(),
            seen: Seen::default(),
            span: Span::new(begun, Observer::default(), Vec::new(), log.as_ref()),
            remembered,
            safe: 0,
            restarts: 0,
            turns: Vec::new(),
            times: Vec::new(),
            firsts: Vec::new(),
            ended: Timestamp(0),
            kept: Vec::new(),
            looks: Vec::new(),
            first_look: Default::default(),
            start: Default::default(),
            starts_late: false,
            calls: 0,
            saved_again: BTreeSet::new(),
            at_check: Vec::new(),
            count: 0,
        };
        for name in NAMES {
            let text = this.lines(12);
            this.world.write(name, &text);
        }
        this.world.write(".gitignore", "out/\n");
        this.world.git(Git::Commit);
        let first = this.dice.below(NAMES.len());
        let second = (first + 1 + this.dice.below(NAMES.len() - 1)) % NAMES.len();
        let side = [
            (NAMES[first], this.lines(9)),
            (NAMES[second], this.lines(9)),
            ("side.txt", "side\n".into()),
        ];
        this.world.git(Git::Branch(&side));
        for _ in 0..this.dice.below(4) {
            let (name, text) = (this.any(30), this.lines(5));
            this.world.write(&name, &text);
        }
        this.world.wait(2 * STEP);
        this.starts_late = !crashes && this.dice.chance(10);
        while !this.starts_late && this.span.seen().looks.is_empty() {
            this.look_while(5);
        }
        if let Some(first) = this.span.seen().looks.first() {
            this.first_look = (first.begun, first.ended);
        }
        this
    }

    fn call(&mut self) -> Box<str> {
        self.calls += 1;
        self.calls.to_string().into()
    }

    /// Sepulkit may end at any time.
    fn restart(&mut self) {
        let Some(folder) = self.remembered.as_ref().filter(|_| self.dice.chance(8)) else {
            return;
        };
        let place = log_in(folder, &self.hidden);
        let log = &place.path;
        if !log.exists() {
            return;
        }
        assert!(!self.hidden.is_in(fs::read(log).unwrap()), "a key in there");
        let (now, kind) = (self.now(), self.dice.below(3));
        let before = self.take_span();
        if kind == 0 {
            before.close(now);
        }
        if kind == 2 {
            // The power was cut, and the last entries never got to the disk. At the end, there can be half of one.
            let bytes = fs::read(log).unwrap();
            let first = bytes.iter().position(|byte| *byte == b'\n').unwrap() + 1;
            let most = bytes.len() - first.max(self.safe);
            let some = bytes.len() - self.dice.below(3_000).min(most);
            fs::write(log, &bytes[..some]).unwrap();
        }
        self.wait();
        let now = self.now();
        self.span = Span::restore(&place, &|_| false, now).unwrap();
        self.safe = fs::metadata(&place.path).unwrap().len() as usize;
        self.restarts += 1;
    }

    fn take_span(&mut self) -> Span {
        let begun = self.span.begun.clone();
        let nobody = Span::new(begun, Observer::default(), Vec::new(), None);
        std::mem::replace(&mut self.span, nobody)
    }

    fn now(&mut self) -> Timestamp {
        let now = self.clock.at(self.world.now());
        if self.clock.was_set_back() {
            self.span.clock_was_set_back();
        }
        now
    }

    fn wait(&mut self) {
        self.world.wait(STEP);
    }

    /// Between two things that a command does. No program is faster than this.
    fn step(&mut self) {
        let millis = match self.dice.chance(40) {
            true => 1 + self.dice.below(3) as u64,
            false => STEP,
        };
        self.world.wait(millis);
    }

    fn lines(&mut self, count: usize) -> String {
        self.count += 1;
        let number = self.count;
        // No line is there twice. So everybody can say whose it is.
        let lines = (0..count).map(|line| format!("{number} {line}{}\n", self.key()));
        lines.collect()
    }

    /// For the end of a new line.
    fn key(&mut self) -> String {
        let has_key = !self.hidden.is_empty() && self.dice.chance(15);
        let key = has_key.then(|| KEYS[self.dice.below(KEYS.len())]);
        key.map(|key| format!(" {key}")).unwrap_or_default()
    }

    /// The name of a file, in some cases of a new one.
    fn any(&mut self, new: usize) -> Name {
        let names = self.world.names();
        let names: Vec<Name> = names
            .into_iter()
            .filter(|it| **it != *".gitignore" && !is_compiled(it))
            .collect();
        if self.dice.chance(new) || names.is_empty() {
            self.count += 1;
            let folder = ["", "src/", "docs/"][self.dice.below(3)];
            return format!("{folder}new{}.txt", self.count).into();
        }
        names[self.dice.below(names.len())].clone()
    }

    /// Without what nobody should hear of.
    fn files(&self) -> Files {
        let names = self.world.names().into_iter();
        let names = names.filter(|name| !is_compiled(name));
        let files = names.filter_map(|name| Some((name.clone(), self.world.text(&name)?)));
        files.collect()
    }

    fn put(&mut self, who: Actor, name: &str, text: Option<&str>, whole: bool) {
        if text.is_some() && self.world.text(name).as_deref() == text {
            self.saved_again.insert((who, name.into()));
        }
        match text {
            Some(text) if whole => self.world.replace(name, text),
            Some(text) => self.world.write(name, text),
            None => self.world.delete(name),
        }
    }

    /// Two files, and the second one may be new.
    fn pair(&mut self) -> (Name, Name) {
        (self.any(0), self.any(30))
    }

    fn copy(&mut self, who: Actor, (from, to): &(Name, Name)) {
        let Some(text) = self.world.text(from).filter(|_| from != to) else {
            return;
        };
        if self.world.text(to).is_some_and(|it| it == text) {
            self.saved_again.insert((who, to.clone()));
        }
        self.world.copy(from, to);
        self.copied.insert((to.clone(), text));
    }

    /// A text with some other lines in it.
    fn changed(&mut self, name: &str) -> String {
        let text = self.world.text(name).unwrap_or_default();
        let mut lines: Vec<String> = text.split_inclusive('\n').map(Into::into).collect();
        for _ in 0..1 + self.dice.below(3) {
            let at = self.dice.below(lines.len() + 1);
            self.count += 1;
            if self.dice.chance(30) && at < lines.len() {
                lines.remove(at);
                continue;
            }
            let key = self.key();
            lines.insert(at, format!("line {}{key}\n", self.count));
        }
        lines.concat()
    }

    /// Does something, and writes down what has really changed.
    fn note(&mut self, who: Actor, what: impl FnOnce(&mut Self)) {
        let before = self.files();
        what(self);
        let (after, at) = (self.files(), self.now());
        let names: BTreeSet<&Name> = before.keys().chain(after.keys()).collect();
        for name in names {
            if before.get(name) != after.get(name) {
                self.log.push(Happened {
                    who,
                    name: name.clone(),
                    before: before.get(name).cloned(),
                    after: after.get(name).cloned(),
                    at,
                });
            }
        }
    }

    // What others do, at any time.

    fn meddle(&mut self, chance: usize) {
        if !self.dice.chance(chance) {
            return;
        }
        self.wait();
        if self.may_be_set && self.dice.chance(2) {
            let millis = [10_000, 60_000, 3_600_000][self.dice.below(3)];
            self.world.set_back(millis);
        }
        match self.dice.below(100) {
            0..55 => {
                let name = self.any(15);
                let (text, whole) = (self.changed(&name), self.dice.chance(50));
                self.note(Actor::User, |it| {
                    it.put(Actor::User, &name, Some(&text), whole)
                });
            }
            55..65 => {
                let name = self.any(0);
                self.note(Actor::User, |it| it.put(Actor::User, &name, None, false));
            }
            65..70 => self.world.git(Git::Commit),
            70..75 => {
                // Nobody is quicker than that.
                self.world.wait(1_001);
                let names = self.pair();
                self.note(Actor::User, |it| it.copy(Actor::User, &names));
            }
            75..88 => self.edit(Actor::Other),
            _ => self.command(Actor::Other),
        }
        self.wait();
    }

    // What agents do.

    fn edit(&mut self, who: Actor) {
        let (name, begun) = (self.any(15), self.now());
        let by = (who == Actor::Other).then(|| "B".into());
        let mut edit = Edit {
            name: name.clone(),
            begun,
            ended: begun,
            by,
            ..Edit::default()
        };
        if !self.dice.chance(15) {
            // Mostly, somebody has read the file right before that and right after it.
            let is_read = self.dice.chance(50);
            let state = |it: &Self| -> State {
                let file = File::on_disk(it.world.text(&name)?.as_bytes());
                match is_read {
                    true => Some(file),
                    false => file.hash.map(File::with_hash),
                }
            };
            edit.before = state(self);
            if edit.before.is_some() {
                let times = self.world.times(&name, false);
                (edit.found_at, edit.found_born) = (times.changed, times.born);
            }
            let (old, text) = (self.world.text(&name), self.changed(&name));
            self.note(who, |it| it.put(who, &name, Some(&text), true));
            edit.after = state(self);
            let old = old.unwrap_or_default();
            let diff = Diff::new(old.as_bytes(), text.as_bytes());
            let mut difference = Difference {
                added: diff.added as u64,
                removed: diff.removed as u64,
                text: diff.text.map(Into::into),
            };
            // Nobody hears more than that from a tool.
            difference.hide(&self.hidden);
            edit.difference = Some(difference);
            (edit.ended, edit.has_worked) = (self.now(), true);
        }
        match who {
            Actor::Other => {
                self.span.others(vec![edit.clone()], Vec::new());
                self.seen.other_edits.push(edit);
            }
            _ => {
                let call = self.call();
                self.span.edits(&call, vec![edit.clone()]);
                self.seen.edits.push(edit);
            }
        }
        self.restart();
    }

    /// A command of this agent begins.
    fn begins(&mut self, command: &mut Command) {
        command.call = Some(self.call());
        self.span.command(command.clone());
        self.restart();
    }

    fn ends(&mut self, mut command: Command) {
        command.ended = Some(self.now());
        self.span.command(command.clone());
        self.seen.commands.push(command);
        self.restart();
    }

    fn command(&mut self, who: Actor) {
        let mut command = Command {
            name: "sed".into(),
            text: "sed".into(),
            begun: self.now(),
            ..Command::default()
        };
        let is_own = who == Actor::Agent;
        let copied = self.dice.chance(25).then(|| self.pair());
        if let Some((from, to)) = &copied {
            // It doesn't always say what it copies.
            let text = match self.dice.chance(70) {
                true => format!("cp {from} {to}"),
                false => "cp -r".into(),
            };
            (command.name, command.text) = (text.clone().into(), text.into());
        }
        if is_own {
            self.begins(&mut command);
            self.meddle(12);
        }
        self.step();
        self.note(who, |it| {
            copied.iter().for_each(|names| it.copy(who, names));
            for _ in 0..it.dice.below(4) {
                let name = it.any(20);
                let (text, whole) = (it.changed(&name), it.dice.chance(30));
                let text = (!it.dice.chance(20)).then_some(&*text);
                it.put(who, &name, text, whole);
            }
        });
        self.step();
        if is_own {
            self.meddle(12);
        }
        if is_own {
            self.ends(command);
        } else {
            command.ended = Some(self.now());
            self.span.others(Vec::new(), vec![command.clone()]);
            self.seen.other_commands.push(command);
        }
    }

    fn with_git(&mut self) {
        let what = ["commit", "merge", "stash", "checkout"][self.dice.below(4)];
        let text: Box<str> = format!("git {what}").into();
        let mut command = Command {
            name: text.clone(),
            text,
            begun: self.now(),
            brings: what != "commit",
            ..Command::default()
        };
        self.begins(&mut command);
        self.step();
        let who = if what == "merge" {
            Actor::Git
        } else {
            Actor::Agent
        };
        self.note(who, |it| match what {
            "commit" => it.world.git(Git::Commit),
            "merge" => it.world.git(Git::GoTo(1)),
            "stash" => {
                it.world.git(Git::Stash);
                it.wait();
                it.world.git(Git::Pop);
            }
            _ => {
                let name = NAMES[it.dice.below(NAMES.len())];
                it.world.git(Git::Restore(name));
            }
        });
        self.step();
        self.ends(command);
    }

    fn check(&mut self) {
        let mut command = Command {
            name: "cargo test".into(),
            text: "cargo test".into(),
            begun: self.now(),
            changes_nothing: true,
            ..Command::default()
        };
        let formats = self.dice.chance(40);
        if formats {
            (command.name, command.text) = ("cargo fmt".into(), "cargo fmt; cargo test".into());
            command.changes_nothing = false;
        }
        self.begins(&mut command);
        if formats {
            let name = self.any(0);
            let text = self.changed(&name);
            self.note(Actor::Agent, |it| {
                it.put(Actor::Agent, &name, Some(&text), false)
            });
            self.wait();
            self.wait();
        }
        let begun = self.world.now();
        self.at_check.push((begun, self.files()));
        self.wait();
        if self.dice.chance(30) {
            let folder = ["", "src/", "docs/"][self.dice.below(3)];
            let text = self.lines(1);
            self.world
                .replace(&format!("{folder}__pycache__/x.pyc"), &text);
        }
        self.meddle(20);
        self.wait();
        // Only the last run of each has all of its files.
        let check = Check {
            name: format!("cargo test {}", self.calls).into(),
            is_test: true,
            begun,
            ended: self.world.now(),
            code: Some([0, 0, 0, 101][self.dice.below(4)]),
            ..Check::default()
        };
        if self.dice.chance(20) {
            self.wait();
            self.wait();
            self.meddle(30);
        }
        self.wait();
        command.checks.push(check);
        self.ends(command);
    }

    /// In so many of 100 cases, the next call has begun, and that has stopped it.
    fn look(&mut self, is_stopped: usize) {
        if self.dice.chance(is_stopped) {
            return;
        }
        self.look_while(5);
    }

    /// In so many of 100 cases, somebody does something in the middle of it.
    fn look_while(&mut self, chance: usize) {
        let Wanted { edited, since } = self.span.wanted();
        let (mut observer, restarts) = (self.span.observer.clone(), self.restarts);
        let begun = self.now();
        let busy = &mut Busy(self, chance);
        let look = observer.look(busy, &edited, since).unwrap();
        // If Sepulkit has ended in the middle of it, nobody knows what it has seen.
        if self.restarts == restarts {
            let ended = self.now();
            self.looks.push((begun, ended));
            let times = Look {
                begun,
                ended,
                ..look
            };
            self.span.look(times, observer);
        }
    }

    /// What's saved about the turn as it is now.
    fn known(&self) -> Evidence {
        Report::of(&self.span, &self.hidden).evidence
    }

    /// Nothing of a key may be in what's saved and shown.
    fn find_key(&self, saved: &impl Serialize) -> Option<String> {
        let saved = serde_json::to_string(saved).unwrap();
        let found = self.hidden.is_in(&saved);
        found.then(|| format!("a key is in there: {saved}"))
    }

    /// What happens after the last one isn't a part of the turn any more.
    fn end_turn(&mut self, tally: &mut Tally) -> Vec<String> {
        self.look_while(0);
        let first = &self.span.seen().looks[0];
        let starts_late = self.starts_late && self.turns.is_empty();
        if self.remembered.is_none() && !first.is_old && !starts_late {
            // It may have come late, when still nothing had happened.
            self.first_look = (first.begun, first.ended);
        }
        let seen = self.span.seen();
        if self.turns.is_empty() && !(seen.edits.is_empty() && seen.commands.is_empty()) {
            // Otherwise, the next one begins where this one has begun.
            self.start = self.first_look;
        }
        // After a power cut, even the first look can be gone. Then nobody knows what was there before.
        let has_start = first.is_old || first.begun == self.first_look.0;
        assert!(has_start || starts_late || !self.span.seen().absences.is_empty());
        // If nobody knows what has changed since the turn before, there's nothing to compare.
        let between = evidence(self.span.seen()).between;
        let evidence = Evidence {
            between,
            ..self.known()
        };
        let mut wrong = self.judge(tally, "", &evidence, self.first_look, has_start);
        wrong.extend(self.find_key(&evidence));
        self.span.is_reported(&evidence);
        let ended = self.now();
        self.times.push([self.ended, self.first_look.1, ended]);
        self.ended = ended;
        self.firsts.push(self.span.begun.turn);
        self.turns.push(Known {
            turns: vec![self.span.last],
            evidence,
        });
        wrong
    }

    /// The turn ends, and the next one begins. In between, the user does something. Sometimes, there are also turns in
    /// which the agent only says something.
    fn next_turn(&mut self, tally: &mut Tally) -> Vec<String> {
        let (before, mut may_go_on) = (self.ended, self.dice.chance(25));
        let mut wrong = self.end_turn(tally);
        // There are stories about that.
        self.may_be_set = false;
        let end = self.now();
        loop {
            for _ in 0..self.dice.below(3) {
                self.meddle(60);
                if self.dice.chance(40) {
                    wrong.extend(self.undo(tally, false));
                }
            }
            self.wait();
            if self.dice.chance(30) {
                self.world.rest();
            }
            if std::mem::take(&mut may_go_on) {
                // Something wakes the agent up, and it goes on with the same turn. So that one says everything again.
                self.turns.pop();
                self.times.pop();
                self.firsts.pop();
                self.ended = before;
                self.span.goes_on(PromptId::new());
                self.look(30);
                self.may_be_set = true;
                return wrong;
            }
            let begun = Begun {
                turn: PromptId::new(),
                at: self.now(),
                ..self.span.begun.clone()
            };
            self.span = self.take_span().next(begun, None);
            self.look(30);
            if !self.dice.chance(25) {
                break;
            }
            let turn = self.span.begun.turn;
            self.turns.last_mut().unwrap().turns.push(turn);
        }
        self.may_be_set = true;
        let first = &self.span.seen().looks[0];
        self.first_look = match first.is_old {
            // Nobody has seen what was there when the turn began.
            true => (end, self.span.begun.at),
            false => (first.begun, first.ended),
        };
        wrong
    }

    /// Everything that happens in a turn, or in several if Sepulkit doesn't crash. Returns what was claimed wrongly.
    pub fn play(mut self, tally: &mut Tally) -> Vec<String> {
        self.start = self.first_look;
        let mut wrong = Vec::new();
        for _ in 0..3 + self.dice.below(10) {
            self.now();
            let is_right = !self.clock.was_set_back();
            if self.remembered.is_none() && is_right && self.dice.chance(8) {
                wrong.extend(self.next_turn(tally));
            }
            let is_command = match self.dice.below(25) {
                0..10 => {
                    self.edit(Actor::Agent);
                    false
                }
                10..16 => {
                    self.command(Actor::Agent);
                    true
                }
                16..19 => {
                    self.with_git();
                    true
                }
                _ => {
                    self.check();
                    true
                }
            };
            if self.dice.chance(40) {
                // The next one is from the same reply, so there's no time to look.
                self.world.wait(self.dice.below(4) as u64);
                continue;
            }
            if is_command {
                self.look(30);
                self.restart();
            }
            if self.dice.chance(2) {
                self.world.rest();
            }
            self.wait();
            self.meddle(12);
            self.wait();
            if self.dice.chance(15) {
                wrong.extend(self.undo(tally, true));
            }
            if self.dice.chance(5) {
                wrong.extend(self.undo_itself(tally));
            }
        }
        self.wait();
        wrong.extend(self.end_turn(tally));
        for _ in 0..self.dice.below(3) {
            wrong.extend(self.undo(tally, false));
        }
        if self.turns.len() > 1 {
            let all = together(self.turns.clone());
            let has_start = !self.starts_late;
            wrong.extend(self.judge(tally, "together: ", &all, self.start, has_start));
        }
        // From now on, nobody sees what others do.
        for _ in 0..self.dice.below(5) {
            self.meddle(40);
            wrong.extend(self.undo(tally, false));
        }
        wrong
    }

    /// `which`: what comes before everything that's counted.
    fn judge(
        &self,
        tally: &mut Tally,
        which: &str,
        evidence: &Evidence,
        (begun, first): (Timestamp, Timestamp),
        has_start: bool,
    ) -> Vec<String> {
        let mut wrong = Vec::new();
        let mut never = |what: String| wrong.push(format!("{which}{what}"));
        let turn: Vec<&Happened> = self.log.iter().filter(|it| it.at >= begun).collect();
        let end = self.files();
        let mut start = end.clone();
        for it in turn.iter().rev() {
            match &it.before {
                Some(text) => drop(start.insert(it.name.clone(), text.clone())),
                None => drop(start.remove(&it.name)),
            }
        }
        let mut count = |what: String| *tally.entry(format!("{which}{what}")).or_default() += 1;
        // What somebody has changed while the first look was looking can be on either side.
        let is_during = |name: &str| {
            let mut all = turn.iter();
            all.any(|it| &*it.name == name && it.at <= first)
        };
        let names: BTreeSet<&Name> = start.keys().chain(end.keys()).collect();
        let names = names
            .into_iter()
            .filter(|name| has_start && !is_during(name));
        for name in names {
            // What has only changed between two turns has nothing to do with the agent. And in one turn, it can take back
            // what it has done in another one.
            let mut turns = self.turns.iter().map(|turn| &turn.evidence);
            let is_undone = |piece: &Piece| {
                let mut undone = self.turns.iter().flat_map(|it| &it.evidence.undone);
                undone.any(|it| {
                    let is_it =
                        is_same(&it.before, &piece.before) && is_same(&it.after, &piece.after);
                    it.name == *name && is_it
                })
            };
            let is_in_one = turns.any(|turn| {
                let is_gone = back(turn, name) == Back::Everything;
                let pieces = turn.files.get(name).into_iter().flatten();
                let mut pieces = pieces.filter(|it| it.who != Who::Undone && !is_undone(it));
                pieces.any(|it| !(it.who.is_own() && is_gone))
            });
            let was_between = !which.is_empty() && !is_in_one;
            match (
                start.get(name) != end.get(name),
                evidence.files.contains_key(name),
            ) {
                (true, false) if was_between => {}
                (true, false) => {
                    let turns = self.turns.iter();
                    let pieces = turns.map(|it| (it.evidence.files.get(name), &it.evidence.undone));
                    let pieces: Vec<_> = pieces.collect();
                    never(format!("missing: {name}\n{pieces:?}\n{}", self.tell(name)));
                }
                (false, true) => never(format!("not changed: {name}")),
                (true, true) => count("changed files".into()),
                (false, false) => {}
            }
        }
        // Of all turns together, only what's left counts.
        let all = (!which.is_empty()).then(|| list(evidence));
        // If nobody can compare one of the steps, nothing is counted. And what was taken back within a turn is a step of
        // its own if somebody else was at the file in between.
        let all = all.iter().flat_map(|all| &all.files);
        let is_within = |name: &str| {
            let mut undone = self.turns.iter().flat_map(|it| &it.evidence.undone);
            undone.any(|it| it.is_within && *it.name == *name)
        };
        let counts = |it: &&ChangedFile| it.added.is_some() || it.removed.is_some();
        for file in all.filter(counts).filter(|it| !is_within(&it.name)) {
            let own = file.differences.iter().filter(|it| it.can_undo);
            let lines = own.flat_map(|it| it.diff.as_deref().unwrap().lines());
            for line in lines.filter_map(|line| line.strip_prefix(['+', '-'])) {
                let who = turn.iter().filter(|it| *it.name == *file.name);
                let who: Vec<_> = who.filter(|it| touches(it, line)).collect();
                // If a command has run between the same two looks, all of it belongs to that.
                let is_alone = |at: Timestamp| {
                    let looks = self.looks.iter();
                    let since = looks.clone().filter(|(_, ended)| *ended <= at).max();
                    let until = looks.filter(|(begun, _)| *begun >= at).min();
                    let mut commands = self.seen.commands.iter();
                    !commands.any(|it| {
                        since.is_none_or(|(begun, _)| *begun <= it.ended.unwrap())
                            && until.is_none_or(|(_, ended)| it.begun <= *ended)
                    })
                };
                if let [_, last] = who[..]
                    && last.who == Actor::Undo
                    && is_alone(last.at)
                {
                    let (name, story) = (&file.name, self.tell(&file.name));
                    let pieces = &evidence.files[&*file.name];
                    never(format!(
                        "{line:?} still counts in {name}: {pieces:?}\n{story}"
                    ));
                }
            }
        }
        for (name, pieces) in &evidence.files {
            let mine: Vec<&&Happened> = turn.iter().filter(|it| it.name == *name).collect();
            let (one, last) = (&pieces[0], &pieces[pieces.len() - 1]);
            if has_start && !is_during(name) && !is_it(&one.before, start.get(name)) {
                never(format!(
                    "the start of {name} is wrong: {pieces:?}\n{}",
                    self.tell(name)
                ));
            }
            if !is_it(&last.after, end.get(name)) {
                never(format!(
                    "the end of {name} is wrong: {pieces:?}\n{}",
                    self.tell(name)
                ));
            }
            for piece in pieces {
                let has_time = piece.who != Who::Unknown || !self.clock.was_set_back();
                count(match has_time {
                    true => format!("pieces: {}", kind(&piece.who)),
                    false => "pieces: with a clock that was set back".into(),
                });
                // Everything that has really happened between the two states. If the same has happened more than once,
                // any of it will do.
                let is_start = |at: &usize| is_it(&piece.before, mine[*at].before.as_ref());
                let is_end = |at: &usize| is_it(&piece.after, mine[*at].after.as_ref());
                let spans = (0..mine.len()).filter(is_start).flat_map(|from| {
                    let to = (from..mine.len()).filter(is_end);
                    to.map(move |to| (from, to))
                });
                let spans: Vec<_> = spans.map(|(from, to)| &mine[from..=to]).collect();
                if spans.is_empty() {
                    let (who, story) = (&piece.who, self.tell(name));
                    let what = format!("nothing like that has happened to {name}");
                    never(format!("{who:?}: {what}\n{pieces:?}\n{story}"));
                }
                // If somebody has done something and taken it back, nobody has to say so.
                let is_right = |span: &&[&&Happened]| {
                    self.is_right(piece, name, span, &mine)
                        || self.is_right(piece, name, &without_detours(span), &mine)
                };
                if spans.iter().any(is_right) {
                    let has_own = |span: &&[&&Happened]| {
                        span.iter()
                            .any(|it| matches!(it.who, Actor::Agent | Actor::Git))
                    };
                    if piece.who.is_own() && !spans.iter().any(has_own) {
                        count("pieces: while a command ran, but by somebody else".into());
                    }
                } else if matches!(piece.who, Who::Command(_) | Who::Git(_)) {
                    // The last one gets all of it. But all commands of the agent that it can be are named.
                    let has_own =
                        |span: &&[&&Happened]| span.iter().any(|it| it.who < Actor::Other);
                    count(match spans.iter().any(has_own) {
                        true => "pieces: two at the same file between two looks".into(),
                        // Such as `git stash`, which writes again what the user has written before.
                        false => "pieces: a command, but it only came after somebody else".into(),
                    });
                    let has_all = |span: &&[&&Happened]| {
                        self.names_all(&piece.who, span)
                            || self.names_all(&piece.who, &without_detours(span))
                    };
                    if !spans.iter().any(has_all) {
                        let (who, story) = (&piece.who, self.tell(name));
                        never(format!("{who:?} leaves one out: {name}\n{story}"));
                    }
                } else if matches!(piece.who, Who::Edit | Who::OtherAfter(_)) {
                    // Then it's right, and only nobody can see why: the file was the same again in between.
                    count("pieces: somebody has taken back something in between".into());
                } else if mine.iter().any(|it| self.was_copied(it)) {
                    // Nobody can see that if the time could be true, and if the original has changed again.
                    count("pieces: a copy looks older than it is".into());
                } else {
                    let (who, story) = (&piece.who, self.tell(name));
                    never(format!("{who:?} is wrong: {name}\n{story}"));
                }
            }
        }
        for checked in &evidence.checks {
            count("checks".into());
            let check = &checked.check;
            let Some(since) = &checked.since else {
                count(match self.clock.was_set_back() {
                    true => "checks: with a clock that was set back".into(),
                    false => "checks: not known".into(),
                });
                continue;
            };
            let (_, then) = self
                .at_check
                .iter()
                .find(|(at, _)| *at == check.begun)
                .unwrap();
            let names: BTreeSet<&Name> = then.keys().chain(end.keys()).collect();
            let names = names
                .into_iter()
                .filter(|name| then.get(*name) != end.get(*name));
            let mut really: BTreeSet<&Name> = names.collect();
            // A new file that has appeared while the check ran counts as its own. The list has it, though.
            let others_ran = self.others_ran_before(check);
            let is_own = |name: &&Name| {
                let mut later = turn
                    .iter()
                    .filter(|it| it.name == **name && it.at >= check.begun);
                then.get(*name).is_none()
                    && !others_ran
                    && later.all(|it| it.at.0 <= check.ended.0 + STEP)
            };
            let own: Vec<&Name> = really.iter().copied().filter(is_own).collect();
            really.retain(|name| !own.contains(name));
            really.retain(|name| {
                let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
                !since.contains_key(&*format!("{folder}/"))
            });
            let missing: Vec<&&Name> = really
                .iter()
                .filter(|name| !since.contains_key(**name))
                .collect();
            match (since.is_empty(), missing.is_empty()) {
                // A file that was made right before the check, and nobody has seen it.
                (true, false) => count("checks: nothing since, and that's wrong".into()),
                // The line says that something has changed, and the list lacks one of several.
                (false, false) => count("checks: one is missing in the list".into()),
                (true, true) => count("checks: nothing since".into()),
                (false, true) if really.is_empty() => {
                    count("checks: more careful than necessary".into())
                }
                (false, true) => count("checks: something since".into()),
            }
        }
        wrong
    }

    fn was_copied(&self, it: &Happened) -> bool {
        let after = it.after.clone();
        after.is_some_and(|text| self.copied.contains(&(it.name.clone(), text)))
    }

    /// Whether all commands of the agent that have changed something in this time are in the name.
    fn names_all(&self, who: &Who, span: &[&&Happened]) -> bool {
        let (Who::Command(name) | Who::Git(name)) = who else {
            return true;
        };
        let has_more = name.contains('…');
        let is_named = |it: &&Command| has_more || name.split("; ").any(|name| *it.name == *name);
        let named: Vec<&Command> = self.seen.commands.iter().filter(is_named).collect();
        let mut own = span.iter().filter(|it| it.who < Actor::Other);
        own.all(|it| {
            let ran = |command: &&Command| {
                command.begun <= it.at && command.ended.is_some_and(|ended| it.at <= ended)
            };
            named.iter().any(ran)
        })
    }

    /// Whether that's true for what has happened in this time. `all` is everything that has happened to the file.
    fn is_right(
        &self,
        piece: &Piece,
        name: &Name,
        span: &[&&Happened],
        all: &[&&Happened],
    ) -> bool {
        let is_by = |actors: &[Actor]| span.iter().all(|it| actors.contains(&it.who));
        match &piece.who {
            // Of several turns together, only what's left of it counts.
            Who::Edit => is_by(&[Actor::Agent, Actor::Undo]),
            Who::Undone => is_by(&[Actor::Undo, Actor::Agent]),
            Who::Agent(_) => is_by(&[Actor::Other]),
            Who::Other => is_by(&[Actor::Other, Actor::User, Actor::Undo]),
            // It may be as it was before that again.
            Who::OtherAfter(_) => [Actor::Other, Actor::User].into_iter().any(|it| {
                let has_saved = self.saved_again.contains(&(it, name.clone()));
                has_saved || all.iter().any(|happened| happened.who == it)
            }),
            // It only says "while this ran". That's also true for what somebody else did at that time.
            Who::Command(name) | Who::Git(name) => {
                let has_more = name.contains('…');
                let is_named =
                    |it: &&Command| has_more || name.split("; ").any(|name| *it.name == *name);
                let named = self.seen.commands.iter().filter(is_named);
                let times: Vec<_> = named.map(|it| (it.begun, it.ended.unwrap())).collect();
                let ran = |at: Timestamp| {
                    let is_then = |(begun, ended): &(Timestamp, Timestamp)| {
                        begun.0 <= at.0 + BLUR && at.0 <= ended.0 + 2 * BLUR
                    };
                    times.iter().any(is_then)
                };
                let mut others = span.iter().filter(|it| it.who >= Actor::Other);
                others.all(|it| ran(it.at)) && self.names_all(&piece.who, span)
            }
            Who::Between => is_by(&[Actor::Other, Actor::User, Actor::Undo]),
            Who::Nobody => {
                let undone = self.turns.iter().flat_map(|it| &it.evidence.undone);
                undone.into_iter().any(|it| it.name == *name)
            }
            Who::Maybe(_) | Who::Unknown => true,
        }
    }

    /// Whether something else than checks ran since the last look before this one.
    fn others_ran_before(&self, check: &Check) -> bool {
        let looks = self.looks.iter().map(|(_, ended)| *ended);
        let Some(last) = looks.filter(|ended| *ended <= check.begun).max() else {
            return true;
        };
        let (own, others) = (&self.seen.commands, &self.seen.other_commands);
        let mut all = own.iter().chain(others).filter(|it| !it.changes_nothing);
        all.any(|it| it.begun < check.begun && it.ended.unwrap() > last)
    }

    /// Step by step, for whoever wants to know why.
    fn tell(&self, name: &str) -> String {
        let mut events: Vec<(Timestamp, String)> = Vec::new();
        for it in self.log.iter().filter(|it| &*it.name == name) {
            let what = match (&it.before, &it.after) {
                (None, _) => "new",
                (_, None) => "gone",
                _ => "changed",
            };
            events.push((it.at, format!("{:?}: {what}", it.who)));
        }
        for (who, _) in self.saved_again.iter().filter(|(_, it)| &**it == name) {
            events.push((Timestamp(0), format!("{who:?} has saved it once more")));
        }
        for it in self.seen.other_edits.iter().filter(|it| &*it.name == name) {
            events.push((
                it.begun,
                format!("an edit of somebody else: {}", it.has_worked),
            ));
        }
        for it in &self.seen.other_commands {
            events.push((it.begun, "a command of somebody else".into()));
        }
        for it in &self.seen.commands {
            events.push((it.begun, format!("[{}] begins", it.text)));
            events.push((it.ended.unwrap(), format!("[{}] ends", it.text)));
            for check in &it.checks {
                events.push((check.begun, "  the check begins".into()));
                events.push((check.ended, "  the check ends".into()));
            }
        }
        for (since, until) in &self.span.seen().absences {
            events.push((*since, "Sepulkit crashes".into()));
            events.push((*until, "Sepulkit is back".into()));
        }
        for (at, look) in self.span.seen().looks.iter().enumerate() {
            let change = look.changes.get(name).map(|it| (it.at, it.born));
            events.push((look.begun, format!("LOOK {at} begins: {change:?}")));
            events.push((look.ended, format!("LOOK {at} ends")));
        }
        events.sort_by_key(|(at, _)| *at);
        events.iter().fold(String::new(), |mut text, (at, what)| {
            let _ = writeln!(text, "{:>8} {what}", at.0);
            text
        })
    }
}

/// Without what somebody has taken back in between, because nobody can see that.
fn without_detours<'a>(span: &[&'a &Happened]) -> Vec<&'a &'a Happened> {
    let mut left: Vec<&&Happened> = Vec::new();
    for it in span {
        match left.iter().position(|before| before.before == it.after) {
            Some(at) => left.truncate(at),
            None => left.push(it),
        }
    }
    left
}

fn is_it(state: &State, text: Option<&String>) -> bool {
    let hash = |text: &String| File::on_disk(text.as_bytes()).hash;
    state.as_ref().and_then(|it| it.hash.clone()) == text.and_then(hash)
}

fn kind(who: &Who) -> &'static str {
    match who {
        Who::Edit => "edit",
        Who::Command(_) => "command",
        Who::Git(_) => "git",
        Who::Maybe(_) => "maybe",
        Who::Agent(_) => "another agent",
        Who::Other => "somebody else",
        Who::OtherAfter(_) => "somebody else after a command",
        Who::Between => "between two turns",
        Who::Undone => "taken back",
        Who::Nobody => "taken back later",
        Who::Unknown => "unknown",
    }
}

/// Somebody may do something between two things that a look does.
struct Busy<'a, W>(&'a mut Random<W>, usize);

impl<W: World> Project for Busy<'_, W> {
    type Error = W::Error;

    fn now(&self) -> Timestamp {
        self.0.world.now()
    }

    fn status(&mut self) -> Result<Status, W::Error> {
        let status = self.0.world.status();
        self.0.meddle(self.1);
        status
    }

    fn in_commit(&mut self, commit: &Commit, names: &[Name]) -> Result<Vec<State>, W::Error> {
        self.0.world.in_commit(commit, names)
    }

    fn between(&mut self, old: &Commit, new: &Commit) -> Result<Vec<Name>, W::Error> {
        self.0.world.between(old, new)
    }

    fn on_disk(&mut self, files: &[(&Name, Option<&OnDisk>)]) -> Result<Vec<OnDisk>, W::Error> {
        self.0.world.on_disk(files)
    }

    fn times(&mut self, name: &str, is_gone: bool) -> Times {
        self.0.world.times(name, is_gone)
    }

    fn written_since(&mut self, since: Timestamp) -> Result<Written, W::Error> {
        self.0.world.written_since(since)
    }
}
