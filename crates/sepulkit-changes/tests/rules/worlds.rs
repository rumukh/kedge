//! Random worlds. An agent, another one and the user change the same small project at any moment, also while Sepulkit
//! looks at it, and it doesn't always get to that. What the rules claim is compared with what has really happened.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use sepulkit_changes::{
    look::{BLUR, Commit, Name, Observer, OnDisk, Project, Status, Times, Written},
    rules::{Check, Command, Edit, Piece, Seen, Who, evidence},
    state::{File, State},
};
use sepulkit_core::time::Timestamp;

use crate::world::{Git, STEP, World};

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
    dice: Dice,
    log: Vec<Happened>,
    seen: Seen,
    observer: Observer,
    edited: BTreeSet<Name>,
    first_check: Option<Timestamp>,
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
    pub fn new(seed: u64, world: W) -> Self {
        let mut this = Self {
            world,
            dice: Dice::new(seed),
            log: Vec::new(),
            seen: Seen::default(),
            observer: Observer::default(),
            edited: BTreeSet::new(),
            first_check: None,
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
        this.world.wait(STEP);
        this.look(0);
        this
    }

    fn now(&self) -> Timestamp {
        self.world.now()
    }

    fn wait(&mut self) {
        self.world.wait(STEP);
    }

    fn lines(&mut self, count: usize) -> String {
        self.count += 1;
        let number = self.count;
        let lines = (0..count).map(|_| format!("{number} {}\n", self.dice.below(100)));
        lines.collect()
    }

    /// The name of a file, in some cases of a new one.
    fn any(&mut self, new: usize) -> Name {
        let names = self.world.names();
        let names: Vec<Name> = names
            .into_iter()
            .filter(|it| **it != *".gitignore")
            .collect();
        if self.dice.chance(new) || names.is_empty() {
            self.count += 1;
            let folder = ["", "src/", "docs/"][self.dice.below(3)];
            return format!("{folder}new{}.txt", self.count).into();
        }
        names[self.dice.below(names.len())].clone()
    }

    fn files(&self) -> Files {
        let names = self.world.names().into_iter();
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

    /// A text with some other lines in it.
    fn changed(&mut self, name: &str) -> String {
        let text = self.world.text(name).unwrap_or_default();
        let mut lines: Vec<String> = text.split_inclusive('\n').map(Into::into).collect();
        for _ in 0..1 + self.dice.below(3) {
            let at = self.dice.below(lines.len() + 1);
            self.count += 1;
            match self.dice.chance(30) && at < lines.len() {
                true => drop(lines.remove(at)),
                false => lines.insert(at, format!("line {}\n", self.count)),
            }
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
            70..88 => self.edit(Actor::Other),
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
            let state = |it: &Self| -> State {
                let text = it.world.text(&name)?;
                File::on_disk(text.as_bytes()).hash.map(File::with_hash)
            };
            edit.before = state(self);
            let found_at = |it: &mut Self| it.world.times(&name, false).changed;
            edit.found_at = edit.before.is_some().then(|| found_at(self)).flatten();
            let text = self.changed(&name);
            self.note(who, |it| it.put(who, &name, Some(&text), true));
            edit.after = state(self);
            (edit.ended, edit.has_worked) = (self.now(), true);
            if who == Actor::Agent {
                self.edited.insert(name);
            }
        }
        match who {
            Actor::Other => self.seen.other_edits.push(edit),
            _ => self.seen.edits.push(edit),
        }
    }

    fn command(&mut self, who: Actor) {
        let mut command = Command {
            name: "sed".into(),
            text: "sed".into(),
            begun: self.now(),
            ..Command::default()
        };
        let is_own = who == Actor::Agent;
        if is_own {
            self.meddle(12);
        }
        self.wait();
        self.note(who, |it| {
            for _ in 0..it.dice.below(4) {
                let name = it.any(20);
                let (text, whole) = (it.changed(&name), it.dice.chance(30));
                let text = Some(&*text).filter(|_| !it.dice.chance(20));
                it.put(who, &name, text, whole);
            }
        });
        self.wait();
        if is_own {
            self.meddle(12);
        }
        command.ended = Some(self.now());
        if is_own {
            self.seen.commands.push(command);
            self.look(30);
        } else {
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
        self.wait();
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
        self.wait();
        command.ended = Some(self.now());
        self.seen.commands.push(command);
        self.look(30);
    }

    fn check(&mut self) {
        let mut command = Command {
            name: "cargo test".into(),
            text: "cargo test".into(),
            begun: self.now(),
            changes_nothing: true,
            ..Command::default()
        };
        if self.dice.chance(40) {
            (command.name, command.text) = ("cargo fmt".into(), "cargo fmt; cargo test".into());
            command.changes_nothing = false;
            let name = self.any(0);
            let text = self.changed(&name);
            self.note(Actor::Agent, |it| {
                it.put(Actor::Agent, &name, Some(&text), false)
            });
            self.wait();
            self.wait();
        }
        let begun = self.now();
        self.at_check.push((begun, self.files()));
        self.wait();
        self.meddle(20);
        self.wait();
        let check = Check {
            name: "cargo test".into(),
            is_test: true,
            begun,
            ended: self.now(),
            code: Some([0, 0, 0, 101][self.dice.below(4)]),
            ..Check::default()
        };
        if self.dice.chance(20) {
            self.wait();
            self.wait();
            self.meddle(30);
        }
        self.wait();
        command.ended = Some(self.now());
        command.checks.push(check);
        self.seen.commands.push(command);
        self.first_check = self.first_check.or(Some(begun));
        self.look(30);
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
        let (mut observer, edited) = (self.observer.clone(), self.edited.clone());
        let since = self.first_check;
        let busy = &mut Busy(self, chance);
        let look = observer.look(busy, &edited, since).unwrap();
        self.observer = observer;
        self.seen.looks.push(look);
        // Somebody may have edited something while it looked. Then it's for the next one.
        self.edited = &self.edited - &edited;
        self.first_check = None;
    }

    /// Everything that happens in a turn. Returns what was claimed wrongly.
    pub fn play(mut self, tally: &mut Tally) -> Vec<String> {
        for _ in 0..3 + self.dice.below(10) {
            self.meddle(12);
            self.wait();
            match self.dice.below(25) {
                0..10 => self.edit(Actor::Agent),
                10..16 => self.command(Actor::Agent),
                16..19 => self.with_git(),
                _ => self.check(),
            }
            self.wait();
        }
        self.wait();
        // What happens after the last one isn't a part of the turn any more.
        self.look_while(0);
        self.judge(tally)
    }

    fn judge(&self, tally: &mut Tally) -> Vec<String> {
        let mut wrong = Vec::new();
        let mut never = |what: String| wrong.push(what);
        let evidence = evidence(&self.seen);
        let first = &self.seen.looks[0];
        let turn: Vec<&Happened> = self.log.iter().filter(|it| it.at >= first.begun).collect();
        let end = self.files();
        let mut start = end.clone();
        for it in turn.iter().rev() {
            match &it.before {
                Some(text) => drop(start.insert(it.name.clone(), text.clone())),
                None => drop(start.remove(&it.name)),
            }
        }
        let mut count = |what: String| *tally.entry(what).or_default() += 1;
        // What somebody has changed while the first look was looking can be on either side.
        let is_during = |name: &str| {
            let mut all = turn.iter();
            all.any(|it| &*it.name == name && it.at <= first.ended)
        };
        let names: BTreeSet<&Name> = start.keys().chain(end.keys()).collect();
        for name in names.into_iter().filter(|name| !is_during(name)) {
            match (
                start.get(name) != end.get(name),
                evidence.files.contains_key(name),
            ) {
                (true, false) => never(format!("missing: {name}\n{}", self.tell(name))),
                (false, true) => never(format!("not changed: {name}")),
                (true, true) => count("changed files".into()),
                (false, false) => {}
            }
        }
        for (name, pieces) in &evidence.files {
            let mine: Vec<&&Happened> = turn.iter().filter(|it| it.name == *name).collect();
            let (one, last) = (&pieces[0], &pieces[pieces.len() - 1]);
            if !is_during(name) && !is_it(&one.before, start.get(name)) {
                never(format!("the start of {name} is wrong"));
            }
            if !is_it(&last.after, end.get(name)) {
                never(format!("the end of {name} is wrong"));
            }
            for piece in pieces {
                count(format!("pieces: {}", kind(&piece.who)));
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
                    let who = &piece.who;
                    never(format!("{who:?}: nothing like that has happened to {name}"));
                }
                if spans
                    .iter()
                    .any(|span| self.is_right(piece, name, span, &mine))
                {
                    let has_own = |span: &&[&&Happened]| {
                        span.iter()
                            .any(|it| matches!(it.who, Actor::Agent | Actor::Git))
                    };
                    if piece.who.is_own() && !spans.iter().any(has_own) {
                        count("pieces: while a command ran, but by somebody else".into());
                    }
                } else if matches!(piece.who, Who::Command(_) | Who::Git(_)) {
                    // The last one gets all of it.
                    count("pieces: two at the same file between two looks".into());
                } else if matches!(piece.who, Who::Edit | Who::OtherAfter(_)) {
                    // Then it's right, and only nobody can see why: the file was the same again in between.
                    count("pieces: somebody has taken back something in between".into());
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
                count("checks: not known".into());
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
            own.iter().for_each(|name| drop(really.remove(*name)));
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
            Who::Edit => is_by(&[Actor::Agent]),
            Who::Agent(_) => is_by(&[Actor::Other]),
            Who::Other => is_by(&[Actor::Other, Actor::User]),
            // It may be as it was before that again.
            Who::OtherAfter(_) => [Actor::Other, Actor::User].into_iter().any(|it| {
                let has_saved = self.saved_again.contains(&(it, name.clone()));
                has_saved || all.iter().any(|happened| happened.who == it)
            }),
            // It only says "while this ran". That's also true for what somebody else did at that time.
            Who::Command(command) | Who::Git(command) => {
                let named = self.seen.commands.iter().filter(|it| it.name == *command);
                let times: Vec<_> = named.map(|it| (it.begun, it.ended.unwrap())).collect();
                let ran = |at: Timestamp| {
                    let is_then = |(begun, ended): &(Timestamp, Timestamp)| {
                        begun.0 <= at.0 + BLUR && at.0 <= ended.0 + 2 * BLUR
                    };
                    times.iter().any(is_then)
                };
                let mut others = span.iter().filter(|it| it.who >= Actor::Other);
                others.all(|it| ran(it.at))
            }
            Who::Maybe(_) | Who::Unknown => true,
        }
    }

    /// Whether something else than checks ran since the last look before this one.
    fn others_ran_before(&self, check: &Check) -> bool {
        let looks = self.seen.looks.iter().map(|it| it.ended);
        let last = looks.filter(|ended| *ended <= check.begun).max().unwrap();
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
        for (at, look) in self.seen.looks.iter().enumerate() {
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
