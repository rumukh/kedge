//! Somebody takes back what the agent has done in a random world, and puts some of it back again. That can happen at any
//! time, and nobody waits for it.
//!
//! No line is there twice in such a world. So for each line, everybody can say who has written it or taken it away.

use sepulkit_changes::{undo::undone, words};

use super::*;

/// What's in a file, and `None` if it isn't there.
type Content = Option<String>;

impl<W: World> Random<W> {
    /// Between two turns, or while one is running. Returns what's wrong with it.
    pub fn undo(&mut self, tally: &mut Tally, is_running: bool) -> Vec<String> {
        if self.turns.is_empty() {
            return Vec::new();
        }
        let at = self.dice.below(self.turns.len());
        let evidence = self.turns[at].evidence.clone();
        let Some(name) = self.choose_own(&evidence) else {
            return Vec::new();
        };
        let again = undone(&evidence.undone, &name).last().cloned();
        let again = again.filter(|_| self.dice.chance(40));
        let Some((plan, now, new, wrong)) =
            self.decide(&evidence, &name, again.as_ref(), Some(at), tally)
        else {
            return Vec::new();
        };

        let (begun, id) = (self.now(), self.call());
        self.note(Actor::Undo, |it| {
            it.put(Actor::Undo, &name, new.as_deref(), true)
        });
        let contents = [&now, &new].map(|it| it.as_deref().map(str::as_bytes));
        let since = match is_running {
            true => self.span.begun.turn,
            false => *self.turns.last().unwrap().turns.last().unwrap(),
        };
        let done = Undone {
            since: Some(since),
            was_running: is_running,
            puts_back: again.map(|it| it.id),
            ..plan.done(&id, &name, begun, contents)
        };
        // Everybody who watches hears of it.
        let edit = self.as_edit(&done);
        self.span.others(vec![edit], Vec::new());
        self.kept.push((id, name, now));
        self.turns[at].evidence.undone.push(done);
        self.wait();
        wrong
    }

    /// The agent does the same in its own turn.
    pub fn undo_itself(&mut self, tally: &mut Tally) -> Vec<String> {
        self.look_while(0);
        let evidence = self.span.evidence();
        let Some(name) = self.choose_own(&evidence) else {
            return Vec::new();
        };
        let Some((plan, now, new, wrong)) = self.decide(&evidence, &name, None, None, tally) else {
            return Vec::new();
        };
        let (begun, call) = (self.now(), self.call());
        self.note(Actor::Agent, |it| {
            it.put(Actor::Agent, &name, new.as_deref(), true)
        });
        let contents = [&now, &new].map(|it| it.as_deref().map(str::as_bytes));
        let edit = self.as_edit(&plan.done(&call, &name, begun, contents));
        self.span.edits(&call, vec![edit.clone()]);
        self.seen.edits.push(edit);
        self.kept.push((call, name, now));
        self.wait();
        wrong
    }

    fn as_edit(&mut self, done: &Undone) -> Edit {
        Edit {
            name: done.name.clone(),
            begun: done.at,
            ended: self.now(),
            has_worked: true,
            before: done.before.clone(),
            after: done.after.clone(),
            difference: done.difference.clone(),
            ..Edit::default()
        }
    }

    fn choose_own(&mut self, evidence: &Evidence) -> Option<Name> {
        let has_own = |pieces: &[Piece]| pieces.iter().any(|piece| piece.who.is_own());
        let own = evidence.files.iter().filter(|(_, pieces)| has_own(pieces));
        let own: Vec<&Name> = own.map(|(name, _)| name).collect();
        (!own.is_empty()).then(|| own[self.dice.below(own.len())].clone())
    }

    /// What people see of a file, as they would choose from it.
    fn choose_spot(&mut self, evidence: &Evidence, name: &Name) -> Option<Spot> {
        let around = words::Surroundings {
            top: "/project",
            folder: "",
            output: &|_| None,
        };
        let list = words::list(evidence, &around);
        let file = list.files.iter().find(|file| *file.name == **name)?;
        let spots = file.differences.iter().enumerate().flat_map(|(at, it)| {
            let sections = it.diff.as_deref().and_then(sections).unwrap_or_default();
            sections.into_iter().map(move |section| Spot {
                difference: at,
                head: section.head,
            })
        });
        let spots: Vec<Spot> = spots.collect();
        (!spots.is_empty()).then(|| spots[self.dice.below(spots.len())].clone())
    }

    /// What will be in the file, and what's wrong with that. `None` if nothing happens. `at` is which one of the turns
    /// it's about. Without it, it's the one that's running.
    fn decide(
        &mut self,
        evidence: &Evidence,
        name: &Name,
        again: Option<&Undone>,
        at: Option<usize>,
        tally: &mut Tally,
    ) -> Option<(Plan, Content, Content, Vec<String>)> {
        let is_sure = self.dice.chance(50);
        let what = match self.dice.chance(50) {
            true => What::File,
            false => self
                .choose_spot(evidence, name)
                .map_or(What::File, What::Spot),
        };
        let now = self.world.text(name);
        let bytes = now.as_deref().map(str::as_bytes);
        let commits = self.turns.iter().map(|turn| turn.evidence.commit.clone());
        let commits: Vec<Commit> = [evidence.commit.clone()]
            .into_iter()
            .chain(commits)
            .collect();
        let in_git = commits.iter().filter_map(|commit| {
            let found = self
                .world
                .in_commit(commit, std::slice::from_ref(name))
                .unwrap()
                .remove(0);
            found?.text
        });
        let in_git: Vec<_> = in_git.collect();
        let mut contents = Contents::default();
        bytes.into_iter().for_each(|bytes| contents.add(bytes));
        contents.add_turn(evidence, name);
        for turn in &self.turns {
            contents.add_turn(&turn.evidence, name);
        }
        for text in &in_git {
            contents.add_from_git(|| Some(text.as_bytes().to_vec()));
        }
        let plan = match again {
            Some(undone) => put_back(undone, bytes, &mut contents),
            None => take_back(evidence, name, &what, is_sure, bytes, &mut contents),
        };
        let does = if again.is_some() { "put back" } else { "undo" };
        let mut count = |what: &str| *tally.entry(format!("{does}: {what}")).or_default() += 1;
        let plan = match plan {
            Ok(plan) => plan,
            Err(no) => {
                count(match no {
                    No::NotOwn => "not by the agent",
                    No::NotThere => "WRONG: there's no such part",
                    No::Done => "done already",
                    No::AsBefore => "as before already",
                    No::Ask(_) => "asks",
                    No::Touched(_) => "stops: touched",
                    No::Alike(_) => "stops: alike",
                    No::IsGone => "stops: gone",
                    No::IsThere => "stops: another one is there",
                    No::NotText => "stops: nobody can compare it",
                    No::Unknown => "stops: nobody knows what was in it",
                });
                return None;
            }
        };
        let new = match &plan.goal {
            Goal::Content(bytes) => Some(String::from_utf8(bytes.clone()).unwrap()),
            Goal::Nothing => None,
            Goal::File(file, text) => {
                let is_it = |text: &&String| {
                    let hash = File::on_disk(text.as_bytes()).hash;
                    hash == file.hash || hash == file.on_windows
                };
                let kept = self.kept.iter().filter(|(_, it, _)| it == name);
                let kept = kept.filter_map(|(.., text)| text.as_ref()).find(is_it);
                let text = || text.clone().map(|text| String::from_utf8(text).unwrap());
                match kept.cloned().or_else(text) {
                    Some(text) => Some(text),
                    None => {
                        count("stops: nobody has it any more");
                        return None;
                    }
                }
            }
        };
        count("done");
        let wrong = match again {
            Some(undone) => self.judge_put_back(undone, &now, &new),
            None => {
                let is_whole = matches!(what, What::File);
                self.judge_undo(
                    evidence, name, at, is_whole, is_sure, &now, &new, &mut count,
                )
            }
        };
        let wrong = wrong.into_iter().map(|wrong| {
            let (now, new) = (now.as_deref(), new.as_deref());
            format!(
                "{does} {name}: {wrong}\n{now:?}\n{new:?}\n{}",
                self.tell(name)
            )
        });
        let wrong = wrong.collect();
        Some((plan, now, new, wrong))
    }

    #[expect(clippy::too_many_arguments, reason = "it's only called once")]
    fn judge_undo(
        &self,
        evidence: &Evidence,
        name: &Name,
        at: Option<usize>,
        is_whole: bool,
        is_sure: bool,
        now: &Content,
        new: &Content,
        count: &mut dyn FnMut(&str),
    ) -> Vec<String> {
        let mut wrong = Vec::new();
        let [begun, first, ended] = match at {
            Some(at) => self.times[at],
            None => [self.ended, self.first_look.1, Timestamp(u64::MAX)],
        };
        let since: Vec<&Happened> = self
            .log
            .iter()
            .filter(|it| it.name == *name && it.at > begun)
            .collect();
        let is_mine = |it: &Happened| it.who == Actor::Agent && it.at <= ended;
        // Whoever has said that they're sure has agreed to that: with a command goes everything that has changed since the
        // look before it.
        let commands = self
            .seen
            .commands
            .iter()
            .filter(|it| is_sure && it.begun > begun);
        let times = commands.map(|it| {
            let looks = self.looks.iter().filter(|(_, ended)| *ended <= it.begun);
            (looks.map(|(begun, _)| *begun).max(), it.ended.unwrap())
        });
        let times: Vec<(Option<Timestamp>, Timestamp)> = times.collect();
        let is_while = |it: &Happened| {
            let mut times = times.iter();
            times.any(|(since, until)| {
                since.is_none_or(|since| since.0 <= it.at.0 + BLUR) && it.at.0 <= until.0 + BLUR
            })
        };
        let (was, is) = (lines(now), lines(new));
        for line in was.symmetric_difference(&is) {
            let mut all = since.iter().filter(|it| touches(it, line));
            if !all.any(|it| is_mine(it) || is_while(it)) {
                wrong.push(format!("the agent has nothing to do with {line:?}"));
            }
        }
        if order(now, &is) != order(new, &was) {
            wrong.push("other lines have moved".into());
        }
        // If it's certain that the agent was alone, all of its work has to go.
        let pieces = &evidence.files[name];
        let has_seen_all = !self.starts_late || at.is_some_and(|at| at > 0);
        let is_alone = is_whole
            && has_seen_all
            && self.span.seen().absences.is_empty()
            && pieces.iter().all(|piece| piece.who.is_own())
            && since.iter().all(|it| !is_mine(it) || it.at > first);
        if !is_alone {
            return wrong;
        }
        let start = since.first().map_or(now, |it| &it.before);
        if since.iter().all(|it| is_mine(it)) {
            count("done, and nobody else was there");
            if new != start {
                wrong.push(format!("it isn't what it was before: {start:?}"));
            }
            return wrong;
        }
        let had = lines(start);
        for line in since
            .iter()
            .flat_map(|it| lines(&it.before).into_iter().chain(lines(&it.after)))
        {
            let mut all = since.iter().filter(|it| touches(it, line));
            if all.all(|it| is_mine(it)) && had.contains(line) != is.contains(line) {
                wrong.push(format!("{line:?} isn't as it was before"));
            }
        }
        wrong
    }

    fn judge_put_back(&self, undone: &Undone, now: &Content, new: &Content) -> Vec<String> {
        let mut wrong = Vec::new();
        let (.., before) = self.kept.iter().find(|(id, ..)| *id == undone.id).unwrap();
        let is_same = is_it(&undone.after, now.as_ref());
        if is_same && new != before {
            wrong.push(format!("it isn't what it was before: {before:?}"));
        }
        let after = self.log.iter().find(|it| {
            let is_undo = it.who == Actor::Undo && it.name == undone.name;
            is_undo && it.before == *before && is_it(&undone.after, it.after.as_ref())
        });
        let after = after.and_then(|it| it.after.clone());
        let (had, has) = (lines(before), lines(&after));
        let (was, is) = (lines(now), lines(new));
        for line in was.symmetric_difference(&is) {
            if had.contains(line) == has.contains(line) {
                wrong.push(format!("nobody had taken back {line:?}"));
            }
        }
        if order(now, &is) != order(new, &was) {
            wrong.push("other lines have moved".into());
        }
        wrong
    }
}

fn lines(text: &Content) -> BTreeSet<&str> {
    text.iter().flat_map(|text| text.lines()).collect()
}

/// Those that are somewhere else as well, in their order here.
fn order<'a>(text: &'a Content, others: &BTreeSet<&str>) -> Vec<&'a str> {
    let all = text.iter().flat_map(|text| text.lines());
    all.filter(|line| others.contains(line)).collect()
}

fn touches(it: &Happened, line: &str) -> bool {
    lines(&it.before).contains(line) != lines(&it.after).contains(line)
}
