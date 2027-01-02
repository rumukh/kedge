//! Somebody takes back what the agent has done in a random world, and puts some of it back again. That can happen at any
//! time, and nobody waits for it.
//!
//! No line is there twice in such a world. So for each line, everybody can say who has written it or taken it away.

use sepulkit_changes::{
    disk::{Problem, Wish},
    report::Report,
    state::is_same,
    undo::undone,
    words,
};

use super::*;

/// What's in a file, and `None` if it isn't there.
type Content = Option<String>;

/// What somebody wanted to take back.
struct Asked<'a> {
    evidence: &'a Evidence,
    name: &'a Name,
    /// See [`Random::do_it`].
    at: Option<usize>,
    is_whole: bool,
    is_sure: bool,
    /// So much had happened before that.
    known: usize,
}

impl<W: World> Random<W> {
    /// Between two turns, or while one is running. Returns what's wrong with it.
    pub fn undo(&mut self, tally: &mut Tally, is_running: bool) -> Vec<String> {
        if self.turns.is_empty() {
            return Vec::new();
        }
        let at = self.dice.below(self.turns.len());
        let Some((undone, wrong)) = self.do_it(Actor::Undo, Some(at), tally) else {
            return Vec::new();
        };
        let since = match is_running {
            true => self.span.begun.turn,
            false => *self.turns.last().unwrap().turns.last().unwrap(),
        };
        let undone = Undone {
            since: Some(since),
            was_running: is_running,
            ..undone
        };
        // Everybody who watches hears of it.
        let edit = self.as_edit(&undone);
        self.span.others(vec![edit], Vec::new());
        self.turns[at].evidence.undone.push(undone);
        self.wait();
        wrong
    }

    /// The agent does the same in its own turn.
    pub fn undo_itself(&mut self, tally: &mut Tally) -> Vec<String> {
        self.look_while(0);
        let Some((undone, wrong)) = self.do_it(Actor::Agent, None, tally) else {
            return Vec::new();
        };
        let (call, edit) = (self.call(), self.as_edit(&undone));
        self.span.edits(&call, vec![edit.clone()]);
        self.seen.edits.push(edit);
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

    /// `at` is which one of the turns it's about. Without it, it's the one that's running. Returns what was done, if it was
    /// possible, and what's wrong with it.
    fn do_it(
        &mut self,
        who: Actor,
        at: Option<usize>,
        tally: &mut Tally,
    ) -> Option<(Undone, Vec<String>)> {
        let mut turns: Vec<Evidence> = self.turns.iter().map(|it| it.evidence.clone()).collect();
        let index = at.unwrap_or(turns.len());
        if at.is_none() {
            turns.push(self.span.evidence());
        }
        let evidence = turns[index].clone();
        let has_own = |pieces: &[Piece]| pieces.iter().any(|piece| piece.who.is_own());
        let own = evidence.files.iter().filter(|(_, pieces)| has_own(pieces));
        let own: Vec<&Name> = own.map(|(name, _)| name).collect();
        if own.is_empty() {
            return None;
        }
        let name = own[self.dice.below(own.len())].clone();
        let again = undone(&evidence.undone, &name).last();
        let again = again.filter(|_| self.dice.chance(40));
        let what = match again {
            Some(undone) => What::Undone(undone.id.clone()),
            None if self.dice.chance(50) => What::File,
            None => self
                .choose_spot(&evidence, &name)
                .map_or(What::File, What::Spot),
        };
        let is_sure = self.dice.chance(50);

        let (before, known) = (self.world.text(&name), self.log.len());
        let mut done = None;
        self.note(who, |it| {
            let reports = turns.into_iter().map(|evidence| Report {
                top: it.world.top(),
                folder: String::new(),
                evidence,
            });
            let reports: Vec<Report> = reports.collect();
            let wish = Wish {
                reports: &reports,
                at: index,
                name: &name,
                what: what.clone(),
                is_sure,
                session: "session".into(),
                command: "undo".into(),
            };
            let real = it.world.undo(&wish);
            done = Some(real.unwrap_or_else(|| it.undo_by_hand(&wish)));
        });
        let after = self.world.text(&name);
        let does = match again {
            Some(_) => "put back",
            None => "undo",
        };
        let mut count = |what: &str| *tally.entry(format!("{does}: {what}")).or_default() += 1;
        let undone = match done? {
            Ok(undone) => undone,
            Err(why) => {
                count(reason(&why));
                let wrong = match why {
                    Problem::Failed(why) => Some(format!("{does} {name}: {why}")),
                    Problem::No(_) if before != after => {
                        Some(format!("{does} {name}: it has changed"))
                    }
                    Problem::No(_) => None,
                };
                return wrong.map(|wrong| panic!("{wrong}"));
            }
        };
        count("done");
        let wrong = match again {
            Some(undone) => self.judge_put_back(undone, &before, &after),
            None => {
                let asked = Asked {
                    evidence: &evidence,
                    name: &name,
                    at,
                    is_whole: what == What::File,
                    is_sure,
                    known,
                };
                self.judge_undo(&asked, &before, &after, &mut count)
            }
        };
        let wrong = wrong.into_iter().map(|wrong| {
            let (before, after) = (before.as_deref(), after.as_deref());
            let story = self.tell(&name);
            format!("{does} {name}: {wrong}\n{before:?}\n{after:?}\n{story}")
        });
        let wrong = wrong.collect();
        self.kept.push((undone.id.clone(), name, before.clone()));
        Some((undone, wrong))
    }

    /// As it would happen on a real disk.
    fn undo_by_hand(&mut self, wish: &Wish) -> Result<Undone, Problem> {
        let now = self.world.text(wish.name);
        let bytes = now.as_deref().map(str::as_bytes);
        let commits = wish.reports[..=wish.at].iter().rev();
        let commits = commits.map(|it| it.evidence.commit.clone());
        let commits: BTreeSet<Commit> = commits.collect();
        let in_git = commits.iter().filter_map(|commit| {
            let found = self.world.in_commit(commit, &[wish.name.into()]);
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
                let is_it = |text: &&String| {
                    is_same(&Some(File::on_disk(text.as_bytes())), &Some(file.clone()))
                };
                let kept = self.kept.iter().filter(|(_, it, _)| **it == *wish.name);
                let kept = kept.filter_map(|(.., text)| text.as_ref()).find(is_it);
                let kept = kept.map(|text| text.as_bytes().to_vec());
                Some(
                    kept.or_else(|| text.clone())
                        .ok_or(Problem::No(No::Unknown))?,
                )
            }
        };
        let after = after.map(|bytes| String::from_utf8(bytes).unwrap());
        self.put(Actor::Undo, wish.name, after.as_deref(), true);
        let (id, at) = (self.call(), self.now());
        Ok(plan.done(
            &id,
            wish.name,
            at,
            [bytes, after.as_deref().map(str::as_bytes)],
        ))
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

    fn judge_undo(
        &self,
        asked: &Asked,
        now: &Content,
        new: &Content,
        count: &mut dyn FnMut(&str),
    ) -> Vec<String> {
        let Asked {
            name, at, is_sure, ..
        } = *asked;
        let mut wrong = Vec::new();
        let [begun, first, ended] = match at {
            Some(at) => self.times[at],
            None => [self.ended, self.first_look.1, Timestamp(u64::MAX)],
        };
        let since = self.log[..asked.known].iter();
        let since = since.filter(|it| it.name == *name && it.at > begun);
        let since: Vec<&Happened> = since.collect();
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
        let pieces = &asked.evidence.files[name];
        let has_seen_all = !self.starts_late || at.is_some_and(|at| at > 0);
        let is_alone = asked.is_whole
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

fn reason(why: &Problem) -> &'static str {
    let Problem::No(why) = why else {
        return "WRONG: the disk is the reason";
    };
    match why {
        No::NotOwn => "not by the agent",
        No::NotThere => "WRONG: there's no such part",
        No::Done => "done already",
        No::AsBefore => "as before already",
        No::Ask(_) => "asks",
        No::Touched(_) => "stops: touched",
        No::Alike(_) => "stops: alike",
        No::IsGone => "stops: gone",
        No::IsThere => "stops: another one is there",
        No::IsLink => "WRONG: there are no links here",
        No::NotText => "stops: nobody can compare it",
        No::Unknown => "stops: nobody knows what was in it",
    }
}
