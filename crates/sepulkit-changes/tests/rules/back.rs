//! What's taken out of a text, in random files in which an agent, another one and the user change lines close to each
//! other. Many lines look the same, and some are copies.
//!
//! Each line has an identity that only the test knows. So it can say what should come out.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    process::Command,
};

use sepulkit_changes::back::{self, Block, Text, Why, take_out};
use sepulkit_tools::diff::Diff;

use crate::{number, worlds::Dice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Actor {
    Agent,
    Other,
    User,
}

#[derive(Clone, Debug)]
struct Line {
    /// With its end.
    text: String,
    by: Actor,
    gone: Option<Actor>,
}

const ALIKE: [&str; 6] = [
    "",
    "}",
    "    }",
    "    return None",
    "    Ok(())",
    "        break;",
];

/// Everything that was ever in a file, in its order.
struct File {
    dice: Dice,
    lines: Vec<Line>,
    count: usize,
}

impl File {
    fn new(seed: u64) -> Self {
        let mut file = Self {
            dice: Dice::new(seed),
            lines: Vec::new(),
            count: 0,
        };
        let lines = (0..file.dice.below(41)).map(|_| file.line()).collect();
        let lines = file.ended(lines).into_iter();
        let lines = lines.map(|text| Line {
            text,
            by: Actor::User,
            gone: None,
        });
        file.lines = lines.collect();
        file
    }

    fn line(&mut self) -> String {
        self.count += 1;
        match self.dice.below(100) < 45 {
            true => ALIKE[self.dice.below(ALIKE.len())].into(),
            false => format!("line {}", self.count),
        }
    }

    /// Only the last line can have no end.
    fn ended(&mut self, mut lines: Vec<String>) -> Vec<String> {
        for line in &mut lines {
            *line = format!("{}\n", line.trim_end_matches('\n'));
        }
        match lines.last_mut() {
            Some(last) if last.len() > 1 && self.dice.below(12) == 0 => drop(last.pop()),
            _ => {}
        }
        lines
    }

    fn text(&self) -> String {
        let lines = self.lines.iter().filter(|line| line.gone.is_none());
        lines.map(|line| &*line.text).collect()
    }

    /// As if the agent had never been there.
    fn without_the_agent(&self) -> String {
        let lines = self.lines.iter().filter(|line| line.should_be_there());
        let lines: Vec<&str> = lines.map(|line| line.text.trim_end_matches('\n')).collect();
        let ends = self.lines.iter().rfind(|line| line.should_be_there());
        lines.join("\n")
            + if ends.is_some_and(|it| it.text.ends_with('\n')) {
                "\n"
            } else {
                ""
            }
    }

    /// A few lines at one or two places. Sometimes, they're copied from somewhere else, or only moved.
    fn changed(&mut self, moves: bool) -> String {
        let text = self.text();
        let mut lines: Vec<String> = text.lines().map(Into::into).collect();
        for _ in 0..1 + self.dice.below(2) {
            let at = self.dice.below(lines.len() + 1);
            let count = (1 + self.dice.below(3)).min(lines.len() - at);
            let new = (0..1 + self.dice.below(3)).map(|_| self.line());
            let mut new: Vec<String> = new.collect();
            if !lines.is_empty() && self.dice.below(100) < 25 {
                let from = self.dice.below(lines.len());
                let end = lines.len().min(from + 1 + self.dice.below(4));
                new = lines[from..end].to_vec();
            }
            match self.dice.below(100) {
                0..20 if moves => {
                    let moved: Vec<String> = lines.drain(at..at + count).collect();
                    let to = self.dice.below(lines.len() + 1);
                    lines.splice(to..to, moved);
                }
                0..35 => drop(lines.drain(at..at + count)),
                35..75 => drop(lines.splice(at..at + count, new)),
                _ => drop(lines.splice(at..at, new)),
            }
        }
        self.ended(lines).concat()
    }

    /// Who has done what follows from what people see of it, as with `git blame`.
    fn change(&mut self, who: Actor, new: &str, changes: &[Block]) {
        let there = (0..self.lines.len()).filter(|at| self.lines[*at].gone.is_none());
        let there: Vec<usize> = there.collect();
        let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
        for Block { old, new } in changes.iter().rev() {
            let place = match (old.is_empty(), there.get(old.start)) {
                (false, _) => there[old.end - 1] + 1,
                (true, Some(place)) => *place,
                (true, None) => self.lines.len(),
            };
            for at in old.clone() {
                self.lines[there[at]].gone = Some(who);
            }
            let lines = new_lines[new.clone()].iter().map(|text| Line {
                text: (*text).into(),
                by: who,
                gone: None,
            });
            self.lines.splice(place..place, lines);
        }
        assert_eq!(self.text(), new);
    }

    /// What's true for a line without a copy, whatever happens: if somebody else has written it, it's still there, or
    /// again. And if it's only from the agent, it's gone.
    fn check_lines_without_copies(&self, now: &str, seed: u64) {
        let mut copies: BTreeMap<&str, Vec<&Line>> = BTreeMap::new();
        for line in &self.lines {
            copies.entry(line.text.trim_end()).or_default().push(line);
        }
        let now: BTreeSet<&str> = now.lines().map(str::trim_end).collect();
        for (text, lines) in copies {
            if let [line] = lines[..] {
                assert_eq!(
                    now.contains(text),
                    line.should_be_there(),
                    "{seed}: {text:?}"
                );
            }
        }
    }
}

impl Line {
    fn should_be_there(&self) -> bool {
        self.by != Actor::Agent && self.gone.is_none_or(|gone| gone == Actor::Agent)
    }
}

/// What's different, found in the simplest way that there is. It has nothing to do with the real one.
fn simple(old: &str, new: &str) -> Vec<Block> {
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    // How many lines are the same from here on.
    let mut same = vec![vec![0_usize; new.len() + 1]; old.len() + 1];
    for at in (0..old.len()).rev() {
        for to in (0..new.len()).rev() {
            same[at][to] = match old[at] == new[to] {
                true => same[at + 1][to + 1] + 1,
                false => same[at + 1][to].max(same[at][to + 1]),
            };
        }
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut add = |old: Range<usize>, new: Range<usize>| match blocks.last_mut() {
        Some(last) if (last.old.end, last.new.end) == (old.start, new.start) => {
            (last.old.end, last.new.end) = (old.end, new.end);
        }
        _ => blocks.push(Block { old, new }),
    };
    let (mut at, mut to) = (0, 0);
    while at < old.len() || to < new.len() {
        if at < old.len() && to < new.len() && old[at] == new[to] {
            (at, to) = (at + 1, to + 1);
        } else if to == new.len() || at < old.len() && same[at + 1][to] >= same[at][to + 1] {
            add(at..at + 1, to..to);
            at += 1;
        } else {
            add(at..at, to..to + 1);
            to += 1;
        }
    }
    blocks
}

fn text(text: &str) -> Text {
    Text::new(text.as_bytes()).unwrap()
}

/// What an agent's step has changed, as it's saved.
fn saved(old: &str, new: &str) -> Vec<Block> {
    let difference = Diff::new(old.as_bytes(), new.as_bytes()).text.unwrap();
    for (from, to, goes_back) in [(old, new, false), (new, old, true)] {
        let found = text(from).after(&difference, goes_back).unwrap();
        assert_eq!(found.bytes(), to.as_bytes());
    }
    let sections = back::sections(&difference).unwrap().into_iter();
    sections.flat_map(|section| section.blocks).collect()
}

/// `later` is how often somebody has changed the file after the agent's last step. Nobody knows more than what it's like
/// after all of that.
fn play(seed: u64, later: usize, moves: bool, tally: &mut BTreeMap<String, usize>) {
    let mut file = File::new(seed);
    let mut states = vec![file.text()];
    let mut own = Vec::new();
    let steps = file.dice.below(4) + 1;
    for step in 1..=steps {
        let who = match file.dice.below(4) {
            _ if step == steps => Actor::Agent,
            0 | 1 => Actor::Agent,
            2 => Actor::Other,
            _ => Actor::User,
        };
        let (old, new) = (file.text(), file.changed(moves && who != Actor::Agent));
        let changes = match who {
            Actor::Agent => saved(&old, &new),
            _ => simple(&old, &new),
        };
        file.change(who, &new, &changes);
        if who == Actor::Agent {
            own.push((states.len() - 1, changes));
        }
        states.push(new);
    }
    for _ in 0..later {
        let (old, new) = (file.text(), file.changed(moves));
        file.change(Actor::User, &new, &simple(&old, &new));
    }
    states.push(file.text());
    let on_windows = file.dice.below(2) == 0;
    let ended = |text: &str| match on_windows {
        true => text.replace('\n', "\r\n"),
        false => text.into(),
    };
    let states: Vec<Text> = states.iter().map(|it| text(&ended(it))).collect();
    let mut count = |what: &str| *tally.entry(what.into()).or_default() += 1;
    let now = match take_out(&states, &own) {
        Ok(now) => String::from_utf8(now.bytes()).unwrap(),
        Err(stop) => return count(&format!("stopped: {:?}", stop.why)),
    };
    file.check_lines_without_copies(&now, seed);
    let expected = ended(&file.without_the_agent());
    count(match now == expected {
        true => "right",
        // Between two lines that look the same, nobody can tell which one of them it was.
        false => "at a place that looks the same",
    });
    if now != expected && std::env::var_os("SEPULKIT_SHOW").is_some() {
        println!("{seed}: {states:#?}\n{now}\n-----\n{expected}");
    }
}

#[test]
fn only_what_the_agent_has_done_goes_out() {
    let runs = number("SEPULKIT_RUNS").unwrap_or(1_000);
    let first = number("SEPULKIT_SEED").unwrap_or(1) * 1_000_000;
    for (later, moves) in [(0, false), (1, false), (1, true), (2, true), (5, true)] {
        let mut tally = BTreeMap::new();
        for seed in first..first + runs {
            play(seed * 7 + later as u64, later, moves, &mut tally);
        }
        println!("changed {later} times after that, moves: {moves}: {tally:?}");
        let count = |what: &str| tally.get(what).copied().unwrap_or_default();
        assert!(count("at a place that looks the same") * 10 < count("right"));
    }
}

/// Takes out everything that's different in the first two. The last one is how it's now.
fn without(states: [&str; 3]) -> Result<String, (Why, Range<usize>)> {
    let own = vec![(0, saved(states[0], states[1]))];
    let now = take_out(&states.map(text), &own);
    let now = now.map(|now| String::from_utf8(now.bytes()).unwrap());
    now.map_err(|stop| (stop.why, stop.lines))
}

#[test]
fn it_stops_where_somebody_else_was_at_work() {
    let lines =
        |from: usize, to: usize| -> String { (from..to).map(|line| format!("{line}\n")).collect() };
    let (start, middle, end) = (lines(0, 10), lines(10, 20), lines(20, 30));
    let before = format!("{start}old\n{middle}{end}");
    let after = format!("{start}new\n{middle}{end}");
    // Above it, somebody has written something, and below it, something is gone.
    let now = format!("more\n{start}new\n{middle}");
    let right = format!("more\n{start}old\n{middle}");
    assert_eq!(without([&before, &after, &now]), Ok(right));
    for (now, lines) in [
        // The same line, the next one, and something right next to it.
        (format!("more\n{start}NEW\n{middle}"), 11..12),
        (after.replace("new\n10\n", "new\nten\n"), 11..12),
        (after.replace("new\n", "and\nnew\n"), 10..11),
        (after.replace("new\n", ""), 10..10),
    ] {
        assert_eq!(without([&before, &after, &now]), Err((Why::Touched, lines)));
    }
    // It's the same again, and nobody knows who has done that.
    assert!(without([&before, &after, &before]).is_err());
}

/// An agent makes a copy, and then the user deletes the original. Nobody can tell which one of them is left.
#[test]
fn nobody_takes_a_copy_for_the_original() {
    let (one, two) = ("charge()\ntail\n", "charge()\ncharge()\ntail\n");
    assert_eq!(without([one, two, one]), Err((Why::Touched, 1..1)));
    // The same with a few lines in between.
    let block = "if (paid) {\n    return;\n}\n";
    let (one, two) = (
        format!("{block}tail\n"),
        format!("{block}between\n{block}tail\n"),
    );
    assert!(without([&one, &two, &one]).is_err());
}

#[test]
fn lines_end_as_they_do_there() {
    let (before, after) = ("one\ntwo\nthree\n", "one\nTWO\nmore\nthree\n");
    let on_windows = |text: &str| text.replace('\n', "\r\n");
    let states = [before, after].map(text);
    let own = vec![(0, saved(before, after))];
    // It comes from a commit, and there, each line ends with `\n`.
    let now = text(&(on_windows(after) + "four\r\n"));
    let states = [states[0].clone().with_any_ends(), states[1].clone(), now];
    let found = take_out(&states, &own).unwrap();
    assert_eq!(found.bytes(), (on_windows(before) + "four\r\n").as_bytes());
    // One of them has no end.
    assert_eq!(
        without(["a\nb", "a\nb\nc\n", "a\nb\nc\n"]),
        Ok("a\nb".into())
    );
    assert_eq!(without(["", "a\nb", "a\nb"]), Ok(String::new()));
}

/// Real files: how often it works, and whether it makes a difference if nobody has seen the steps in between.
#[test]
#[ignore = "it needs the history of a project, see SEPULKIT_HISTORY"]
fn a_real_history_says_the_same_as_git() {
    let folder = std::env::var("SEPULKIT_HISTORY").unwrap();
    let git = |args: &[&str]| {
        let git = Command::new("git")
            .arg("-C")
            .arg(&folder)
            .args(args)
            .output();
        let git = git.unwrap();
        git.status.success().then_some(git.stdout)
    };
    let log = "log --first-parent -m --no-renames --reverse --name-only --format=commit:%H";
    let log = git(&log.split(' ').collect::<Vec<_>>()).unwrap();
    let log = String::from_utf8(log).unwrap();
    let mut versions: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut commit = "";
    for line in log.lines().filter(|line| !line.is_empty()) {
        match line.strip_prefix("commit:") {
            Some(id) => commit = id,
            None => versions.entry(line).or_default().push(commit),
        }
    }
    // The more often it has changed, the more often it's asked.
    let all = versions.iter();
    let all = all.flat_map(|(name, commits)| (0..commits.len()).map(move |_| *name));
    let all: Vec<&str> = all.collect();
    let mut dice = Dice::new(number("SEPULKIT_SEED").unwrap_or(1));
    let (mut tally, mut wrong) = (BTreeMap::<String, usize>::new(), Vec::new());
    let place = tempfile::tempdir().unwrap();
    for _ in 0..number("SEPULKIT_RUNS").unwrap_or(1_000) {
        let later = [1, 2, 4, 8, 16][dice.below(5)];
        let name = all[dice.below(all.len())];
        let commits = &versions[name];
        if commits.len() < later + 2 {
            continue;
        }
        let at = 1 + dice.below(commits.len() - later - 1);
        let states = commits[at - 1..=at + later].iter();
        let states = states.map(|commit| git(&["cat-file", "blob", &format!("{commit}:{name}")]));
        let Some(states) = states.collect::<Option<Vec<Vec<u8>>>>() else {
            continue;
        };
        let difference = Diff::new(&states[0], &states[1]).text;
        let Some(sections) = difference.and_then(|it| back::sections(&it)) else {
            continue;
        };
        let Some(states) = states
            .iter()
            .map(|it| Text::new(it))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if sections.is_empty() {
            continue;
        }
        let own = vec![(0, sections[dice.below(sections.len())].blocks.clone())];
        let (first, second, last) = (&states[0], &states[1], &states[states.len() - 1]);
        let at_once = take_out(&[first.clone(), second.clone(), last.clone()], &own);
        let step_by_step = take_out(&states, &own);
        let goal = take_out(&states[..2], &own).unwrap();
        let files = ["now", "after", "before"].map(|name| place.path().join(name));
        for (file, text) in files.iter().zip([last, second, &goal]) {
            fs::write(file, text.bytes()).unwrap();
        }
        let merged = Command::new("git")
            .args(["merge-file", "-p", "-q"])
            .args(&files)
            .output();
        let merged = merged.unwrap();
        let merged = merged.status.success().then_some(merged.stdout);
        let mut count = |what: &str| {
            *tally
                .entry(format!("{later:>2} later: {what}"))
                .or_default() += 1
        };
        merged.is_some().then(|| count("works with Git"));
        let Ok(at_once) = at_once.map(|it| it.bytes()) else {
            count("stops");
            continue;
        };
        count("works");
        let is_other = merged.is_some_and(|it| it != at_once)
            || step_by_step.is_ok_and(|it| it.bytes() != at_once);
        is_other.then(|| wrong.push(format!("{name} {} {later}", commits[at])));
    }
    println!("{tally:#?}");
    assert_eq!(wrong, Vec::<String>::new());
}
