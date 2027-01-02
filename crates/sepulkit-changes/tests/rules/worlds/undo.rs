//! Somebody takes back what the agent has done in a random world, and puts some of it back again. That can happen at any
//! time, and nobody waits for it.
//!
//! No line is there twice in such a world. So for each line, everybody can say who has written it or taken it away.

use sepulkit_changes::{
    disk::{Problem, Wish},
    report::Report,
    undo::undone,
    words,
};
use sepulkit_link::changes::Changes;

use super::*;
use crate::world::undo;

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
    /// Somebody takes back something of a turn that's over. Returns what's wrong with it.
    pub fn undo(&mut self, tally: &mut Tally, is_running: bool) -> Vec<String> {
        if self.turns.is_empty() {
            return Vec::new();
        }
        let at = self.dice.below(self.turns.len());
        self.undo_by(Actor::Undo, Some(at), is_running, tally)
    }

    /// The agent does the same, mostly with what it has done in this turn.
    pub fn undo_itself(&mut self, tally: &mut Tally) -> Vec<String> {
        // It always hears what it has done until now.
        self.look_while(0);
        let is_earlier = !self.turns.is_empty() && self.dice.chance(30);
        let at = is_earlier.then(|| self.dice.below(self.turns.len()));
        self.undo_by(Actor::Agent, at, true, tally)
    }

    fn undo_by(
        &mut self,
        who: Actor,
        at: Option<usize>,
        is_running: bool,
        tally: &mut Tally,
    ) -> Vec<String> {
        let Some((undone, wrong)) = self.do_it(who, at, tally) else {
            return Vec::new();
        };
        let since = match is_running {
            true => self.span.last,
            false => *self.turns.last().unwrap().turns.last().unwrap(),
        };
        let by_agent = who == Actor::Agent;
        let undone = Undone {
            since: Some(since),
            was_running: is_running,
            by_agent,
            ..undone
        };
        let edit = Edit {
            name: undone.name.clone(),
            begun: undone.at,
            ended: self.now(),
            has_worked: true,
            before: undone.before.clone(),
            after: undone.after.clone(),
            difference: undone.difference.clone(),
            by: by_agent.then(|| "A".into()),
            ..Edit::default()
        };
        let first = at.map_or(self.span.begun.turn, |at| self.firsts[at]);
        self.span.has_undone(first, edit, undone.clone());
        if let Some(at) = at {
            self.turns[at].evidence.undone.push(undone);
        }
        self.wait();
        self.restart();
        wrong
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
            turns.push(self.known());
        }
        let evidence = turns[index].clone();
        let has_own = |pieces: &[Piece]| pieces.iter().any(|piece| piece.who.is_own());
        let own = evidence.files.iter().filter(|(_, pieces)| has_own(pieces));
        let own: BTreeSet<&Name> = own.map(|(name, _)| name).collect();
        // Nothing may be left of it in the turn itself.
        let out = evidence.undone.iter().map(|it| &it.name);
        let out = out.filter(|name| undone(&evidence.undone, name).next().is_some());
        let names: BTreeSet<&Name> = own.iter().copied().chain(out).collect();
        if names.is_empty() {
            return None;
        }
        let name = names.iter().nth(self.dice.below(names.len()));
        let name = (*name.unwrap()).clone();
        let again = undone(&evidence.undone, &name).last();
        let again = again.filter(|_| !own.contains(&name) || self.dice.chance(40));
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
            let (id, at) = (it.call(), it.now());
            let real = it.world.undo(&wish, &it.hidden);
            done = Some(real.unwrap_or_else(|| {
                let mut done = undo(&mut it.world, &wish, &it.kept, &id, at);
                let differences = done.iter_mut().flat_map(|it| &mut it.difference);
                differences.for_each(|difference| difference.hide(&it.hidden));
                done
            }));
        });
        let after = self.world.text(&name);
        let does = match again {
            Some(it) if it.is_within => "put back what the turn has lost",
            Some(_) => "put back",
            None => "undo",
        };
        let mut count = |what: &str| *tally.entry(format!("{does}: {what}")).or_default() += 1;
        let undone = match done? {
            Ok(undone) => undone,
            Err(why) => {
                let is_key = is_because_of_key(&evidence, &name, &why);
                count(if is_key { "stops: a key" } else { reason(&why) });
                let wrong = match why {
                    Problem::Failed(why) => Some(why),
                    Problem::No(_) if before != after => Some("it has changed".into()),
                    Problem::No(_) if is_key && is_offered(&evidence, &name, &what, &before) => {
                        Some("people could choose it, although a key is in there".into())
                    }
                    Problem::No(_) => None,
                };
                let story = || self.tell(&name);
                let pieces = &evidence.files.get(&name);
                return wrong.map(|wrong| {
                    panic!("{does} {name}: {wrong}\n{what:?}\n{pieces:?}\n{}", story())
                });
            }
        };
        count("done");
        let has_what_stands_for_it = after.as_ref().is_some_and(|text| text.contains(INSTEAD));
        assert!(!has_what_stands_for_it, "{does} {name}: {after:?}");
        if let Some(wrong) = self.find_key(&undone) {
            panic!("{does} {name}: {wrong}");
        }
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

    /// What people see of a file, as they would choose from it.
    fn choose_spot(&mut self, evidence: &Evidence, name: &Name) -> Option<Spot> {
        let list = list(evidence);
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
            let is_undo = matches!(it.who, Actor::Undo | Actor::Agent) && it.name == undone.name;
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

/// What people see.
pub fn list(evidence: &Evidence) -> Changes {
    let around = words::Surroundings {
        top: "/project",
        folder: "",
        output: &|_| None,
        can_undo: true,
    };
    words::list(evidence, &around)
}

/// Whether that's what people hear.
fn is_because_of_key(evidence: &Evidence, name: &str, why: &Problem) -> bool {
    let Problem::No(why) = why else { return false };
    words::why_not(evidence, name, why).contains("because there's a key")
}

/// Whether the list offers that, and it would have to work, because nobody has changed the file since. If it's gone, that
/// depends on the safety net.
fn is_offered(evidence: &Evidence, name: &Name, what: &What, now: &Content) -> bool {
    let list = list(evidence);
    let file = list.files.iter().find(|file| *file.name == **name);
    let can_undo = file.is_some_and(|file| match what {
        What::File => file.can_undo,
        What::Spot(spot) => file.differences[spot.difference].can_undo,
        What::Undone(_) => false,
    });
    let last = evidence.files.get(name).and_then(|it| it.last());
    can_undo && now.is_some() && last.is_some_and(|it| is_it(&it.after, now.as_ref()))
}

fn lines(text: &Content) -> BTreeSet<&str> {
    text.iter().flat_map(|text| text.lines()).collect()
}

/// Those that are somewhere else as well, in their order here.
fn order<'a>(text: &'a Content, others: &BTreeSet<&str>) -> Vec<&'a str> {
    let all = text.iter().flat_map(|text| text.lines());
    all.filter(|line| others.contains(line)).collect()
}

pub fn touches(it: &Happened, line: &str) -> bool {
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
