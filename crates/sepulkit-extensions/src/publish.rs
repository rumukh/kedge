//! From a TypeScript file to a version that counts.
//!
//! Everything is tried in processes that are thrown away afterwards: the types, whether it can be
//! loaded, its tests, and whether its panels can be drawn, also with the states that are there now.
//! Whatever is wrong comes back at once, because each round costs an agent time.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::{Arc, PoisonError},
    time::Duration,
};

use sepulkit_core::id::SessionId;
use sepulkit_extension_messages::{
    Author, Build, Built, Failure, FailureKind, Manifest, Needs, Order, Problem, Question, Reply,
    Saved, Session, TURN_TIME, TestTime, Tested,
    command_line::program_of,
    keys, parts,
    parts::{Form, Part, TEXT_SIZE},
};
use sepulkit_store::extensions::{Code, NewVersion, SavedState};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::{
    changes::{compare_code, other_changes},
    manager::{Extensions, Inner, describe, now, start},
    owner::Owner,
    positions::Positions,
    process::Patience,
    runner::{TO_LOAD, Version},
};

pub const LARGEST_SOURCE: usize = 500_000;

/// How wide a panel is inside if the user hasn't changed that, in pixels.
const PANEL: f64 = 350.0;

/// Nobody can read a smaller text.
const READABLE: f64 = 8.0;

/// Some types that are fine for TypeScript need gigabytes.
const TO_BUILD_MEMORY: u64 = 1 << 30;
const TO_BUILD: Patience = Patience {
    cpu: Duration::from_secs(20),
    total: Duration::from_secs(180),
};
/// The engine gives each test ten seconds, and after twenty seconds, no other one begins.
const TO_TEST: Patience = Patience {
    cpu: Duration::from_secs(45),
    total: Duration::from_secs(240),
};

/// The one that all sessions share, and the last ones of sessions and projects.
const TRIED_STATES: u32 = 6;
/// How many of them are kept.
const PREPARED: usize = 8;

/// A source that has passed all checks.
#[derive(Debug)]
pub struct Prepared {
    pub fingerprint: String,
    pub code: Code,
    pub manifest: Manifest,
    pub manifest_json: String,
    /// What the panels look like at the beginning, as text.
    pub panels: BTreeMap<String, String>,
    pub tests: usize,
    /// What the author should know, although it doesn't keep it from being published.
    pub warnings: Vec<String>,
    /// What doesn't get its key, such as "the panel `todos`".
    pub without_key: Vec<String>,
    pub looks: Vec<Look>,
}

/// A panel as somebody would see it who isn't there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// Such as "The panel `todos` at the beginning".
    pub about: String,
    /// The parts, as JSON.
    pub tree: String,
    /// The panel, if this is how it looks at the beginning.
    pub start_of: Option<String>,
}

/// Each picture costs the agent about as much as a page of text.
pub const MOST_LOOKS: usize = 4;

/// Why a source can't be published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfit {
    /// For its author.
    pub problems: Vec<String>,
    /// It's the source. If not, Sepulkit couldn't check it, maybe because the computer is too busy.
    pub is_wrong: bool,
    /// Everything works, but a test leads to something that can't be drawn. An older version of Sepulkit
    /// didn't look at that.
    pub is_only_in_tests: bool,
    pub looks: Vec<Look>,
}

impl Unfit {
    fn wrong(problems: Vec<String>) -> Self {
        Self {
            problems,
            is_wrong: true,
            is_only_in_tests: false,
            looks: Vec::new(),
        }
    }
}

/// What came of a wish to publish something.
#[derive(Debug)]
pub enum Published {
    /// It counts from now on.
    Version(u32),
    /// There's a version that the author hasn't seen.
    Conflict { newest: u32 },
}

impl Extensions {
    /// Checks a source without changing anything. `file` is its name in messages.
    pub async fn prepare(&self, source: &str, file: &str) -> Result<Arc<Prepared>, Unfit> {
        self.0.prepare(source, file).await
    }

    /// What the user has to be asked before this may be published. `None` if it may do all of what it
    /// wants already.
    pub async fn ask(&self, prepared: &Prepared) -> Option<Question> {
        self.0.ask(prepared).await
    }

    /// Makes it a version, and lets that one count. `known` is the newest version that the author
    /// has seen. Without a question, or if the user has said yes to it.
    pub async fn publish(
        &self,
        prepared: &Arc<Prepared>,
        author: &Author,
        change: &str,
        known: Option<u32>,
    ) -> Result<Published, String> {
        self.0.publish(prepared, author, change, known).await
    }
}

/// The user agrees to the code with this fingerprint and to what it wants. That isn't always the same,
/// because it can depend on the time, for example. If this was shorter, somebody could find two codes
/// that have the same one.
fn fingerprint(source: &str, needs: &Needs) -> String {
    let needs = serde_json::to_vec(needs).unwrap_or_default();
    let hash = Sha256::digest([source.as_bytes(), &needs].join(&0));
    let bytes = hash[..16].iter();
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

impl Inner {
    pub fn recently_prepared(&self, source: &str) -> Option<Arc<Prepared>> {
        let prepared = self.prepared.lock();
        let prepared = prepared.unwrap_or_else(PoisonError::into_inner);
        prepared.iter().find(|it| it.code.source == source).cloned()
    }

    pub async fn prepare(
        self: &Arc<Self>,
        source: &str,
        file: &str,
    ) -> Result<Arc<Prepared>, Unfit> {
        // JavaScript ends a line at a lone carriage return, too. So does the diff that the user sees,
        // but others don't, and then a new line could look like a part of an old one.
        let source = source.replace("\r\n", "\n").replace('\r', "\n");
        if let Some(prepared) = self.recently_prepared(&source) {
            return Ok(prepared);
        }
        // A call is looked at before it runs, and nobody wants to wait twice for the same answer.
        let unfit = || self.unfit.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, known)) = unfit().take_if(|(known, _)| *known == source) {
            return Err(known);
        }
        let prepared = self.prepare_new(source.clone(), file).await;
        if let Err(problem) = &prepared {
            *unfit() = Some((source, problem.clone()));
        }
        prepared
    }

    async fn prepare_new(
        self: &Arc<Self>,
        source: String,
        file: &str,
    ) -> Result<Arc<Prepared>, Unfit> {
        if source.len() > LARGEST_SOURCE {
            let most = LARGEST_SOURCE / 1000;
            let problem = format!("{file} has more than {most} kB.");
            return Err(Unfit::wrong(vec![problem]));
        }
        let built = self.build(&source).await.map_err(|failure| Unfit {
            problems: vec![format!(
                "{file} couldn't be checked: {} Simpler types help.",
                failure.message
            )],
            is_wrong: false,
            ..Unfit::wrong(Vec::new())
        })?;
        let mut problems: Vec<String> = built
            .problems
            .iter()
            .map(|problem| show(problem, &source, file))
            .collect();
        let Some(javascript) = built.javascript else {
            return Err(Unfit::wrong(problems));
        };
        let code = Code {
            source,
            javascript,
            map: built.map.unwrap_or_default(),
        };

        let positions = Positions::read(&code.map);
        let explain = |what: &str, failure: Failure| {
            use FailureKind::{Died, NoReply, Stalled};
            let is_wrong = !matches!(failure.kind, Died | NoReply | Stalled);
            let stack = positions.translate(&failure.stack, file);
            let why = describe(&Failure {
                stack: with_code(&stack, &code.source, file),
                ..failure
            });
            Unfit {
                is_wrong,
                ..Unfit::wrong(vec![format!("{what}: {why}")])
            }
        };
        let mut manifest = match self.load(&code.javascript).await {
            Ok(manifest) => manifest,
            // Most likely it's because of the same mistake.
            Err(_) if !problems.is_empty() => return Err(Unfit::wrong(problems)),
            Err(failure) => return Err(explain(&format!("{file} can't be loaded"), failure)),
        };
        problems.extend(manifest.problems());
        manifest.needs = manifest.needs.without_what_is_free();

        // The tests run also if something is wrong already. That way, an author has all of it at once.
        let tested = match self.test(&code.javascript, &manifest.name).await {
            Ok(tested) => tested,
            Err(_) if !problems.is_empty() => return Err(Unfit::wrong(problems)),
            Err(failure) => return Err(explain("Its tests can't be run", failure)),
        };
        let looks = looks(&tested);
        let known = problems.len();
        for failed in &tested.failed {
            let stack = positions.translate(&failed.thrown.stack, file);
            let what = match failed.name.starts_with("the panel") {
                true => format!("Drawing {}", failed.name),
                false => format!("The test \"{}\"", failed.name),
            };
            let mut text = format!("{what} failed: {}", failed.thrown.message);
            for line in with_code(&stack, &code.source, file).lines() {
                let _ = write!(text, "\n  {line}");
            }
            if failed.name.ends_with("that's there now") {
                text.push_str(
                    "\n  That's what an older version has saved. `migrate` can make it fit.",
                );
            }
            problems.push(text);
        }
        let mut warnings = self.warnings(&manifest);
        let (without_key, notes) = keys_without_effect(&manifest, &self.live());
        warnings.extend(notes);
        let mut panels = BTreeMap::new();
        for (panel, tree) in tested.panels {
            match Part::read(tree.get()) {
                Ok(part) => {
                    warnings.extend(too_wide(&panel, &part));
                    warnings.extend(without_arrows(&manifest, &panel, &part));
                    panels.insert(panel, parts::as_text(&part));
                }
                Err(problem) => problems.push(format!("The panel `{panel}`: {problem}")),
            }
        }
        let is_only_in_tests = problems.is_empty();
        // At the beginning, there's often little in a panel. So a test can find out what would only
        // go wrong once the user has done something.
        let mut told = BTreeSet::new();
        for view in &tested.views {
            let panel = &view.panel;
            let problem = match Part::read(view.tree.get()) {
                Ok(part) => {
                    let note = without_arrows(&manifest, panel, &part);
                    warnings.extend(note.filter(|note| !warnings.contains(note)));
                    continue;
                }
                Err(problem) => problem,
            };
            if told.insert((panel, problem.why.clone())) {
                let test = &view.test;
                problems.push(format!(
                    "The panel `{panel}` in the test \"{test}\": {problem}"
                ));
            }
        }
        warnings.extend(longest_time(&tested.times));
        if !problems.is_empty() {
            if known > 0 && problems.len() > known {
                let note = "The tests have run anyway. What they've found can come from that:";
                problems.insert(known, note.into());
            }
            problems.extend(longest_time(&tested.times));
            return Err(Unfit {
                looks,
                is_only_in_tests,
                ..Unfit::wrong(problems)
            });
        }

        let prepared = Arc::new(Prepared {
            fingerprint: fingerprint(&code.source, &manifest.needs),
            code,
            manifest_json: serde_json::to_string(&manifest).unwrap_or_default(),
            warnings,
            without_key,
            manifest,
            panels,
            tests: tested.passed,
            looks,
        });
        let known = self.prepared.lock();
        let mut known = known.unwrap_or_else(PoisonError::into_inner);
        known.push_back(prepared.clone());
        if known.len() > PREPARED {
            known.pop_front();
        }
        Ok(prepared)
    }

    async fn build(self: &Arc<Self>, source: &str) -> Result<Built, Failure> {
        let inner = self.clone();
        let started = self.block(move || start(&inner.programs.builder, TO_BUILD_MEMORY));
        let mut process = started.await.map_err(cannot_start)?;
        let build = Build {
            source: source.to_owned(),
        };
        process.ask(&build, TO_BUILD).await
    }

    async fn load(self: &Arc<Self>, javascript: &str) -> Result<Manifest, Failure> {
        let inner = self.clone();
        let started = self.block(move || inner.start_engine());
        let mut process = started.await.map_err(cannot_start)?;
        let load = Order::Load {
            javascript: javascript.to_owned(),
        };
        let reply: Reply = process.ask(&load, TO_LOAD).await?;
        match reply.failure {
            Some(failure) => Err(failure),
            None => Ok(reply.manifest.unwrap_or_default()),
        }
    }

    async fn test(
        self: &Arc<Self>,
        javascript: &str,
        name: &str,
    ) -> Result<sepulkit_extension_messages::Tested, Failure> {
        let (inner, name) = (self.clone(), name.to_owned());
        let started = self.block(move || {
            let (saved, sessions) = inner.last_states(&name);
            Ok::<_, String>((inner.start_engine()?, saved, sessions))
        });
        let (mut process, saved, sessions) = started.await.map_err(cannot_start)?;
        let test = Order::Test {
            javascript: javascript.to_owned(),
            saved,
            sessions,
        };
        let reply: Reply = process.ask(&test, TO_TEST).await?;
        match reply.failure {
            Some(failure) => Err(failure),
            None => Ok(reply.tested.unwrap_or_default()),
        }
    }

    /// Some sessions with all of their states, to find out whether a new version can draw them.
    /// Without any, its tests still say whether it works.
    fn last_states(&self, name: &str) -> (Vec<Saved>, Vec<Session>) {
        let recent = self.store.recent_states(name, TRIED_STATES);
        let recent = recent.unwrap_or_default();
        let mut states: BTreeMap<String, Option<String>> = BTreeMap::new();
        let (mut sessions, mut projects) = (Vec::new(), Vec::new());
        for SavedState { owner, json, .. } in recent {
            match Owner::read(&owner) {
                Some(Owner::Session(id)) => {
                    let project = self.host.project(id).unwrap_or_default();
                    sessions.push((owner.clone(), Owner::project(&project).name()));
                }
                Some(Owner::Project(_)) => projects.push(owner.clone()),
                Some(Owner::All) | None => {}
            }
            states.insert(owner, Some(json));
        }
        // A project may have something although none of its sessions has.
        projects.retain(|it| sessions.iter().all(|(_, project)| project != it));
        let nobody = Owner::Session(SessionId::new()).name();
        sessions.extend(projects.into_iter().map(|it| (nobody.clone(), it)));

        let used = sessions.iter().flat_map(|(id, project)| [id, project]);
        for owner in used.chain([&String::new()]) {
            states.entry(owner.clone()).or_insert_with(|| {
                let state = self.store.state(name, owner);
                Some(state.ok()??.json)
            });
        }
        let saved = states.into_iter().map(|(owner, json)| Saved {
            owner,
            is_foreign: json.is_some(),
            state: json.and_then(|json| RawValue::from_string(json).ok()),
        });
        let sessions = sessions.into_iter().map(|(id, project)| Session {
            id,
            project,
            folder: String::new(),
        });
        (saved.collect(), sessions.collect())
    }

    fn warnings(&self, manifest: &Manifest) -> Vec<String> {
        let mut warnings = Vec::new();
        let access = &self.outside.access;
        let programs = manifest.needs.programs.iter();
        let programs: BTreeSet<_> = programs.map(|need| program_of(&need.name)).collect();
        let missing = programs.iter().filter(|name| !access.has_program(name));
        warnings.extend(
            missing.map(|name| format!("There's no program called {name} on this computer.")),
        );
        let name = &manifest.name;
        let missing = self.outside.secrets.missing(name, &manifest.needs.secrets);
        warnings.extend(missing.iter().map(|secret| {
            format!("The user has to enter {secret}: `sepulkit extension secret {name} {secret}`")
        }));
        // There's nothing in a theme that a test could run.
        let runs = manifest.tools.len()
            + manifest.commands.len()
            + manifest.panels.len()
            + manifest.hooks.len()
            + manifest.renderers.len();
        if manifest.mcp {
            warnings.push(format!(
                "Nobody knows yet whether the server works. `{name}.tools` finds it out."
            ));
        } else if manifest.tests == 0 && runs > 0 {
            warnings.push("It has no tests, so nobody knows yet whether it works.".into());
        }
        warnings
    }

    pub async fn ask(self: &Arc<Self>, prepared: &Prepared) -> Option<Question> {
        let manifest = &prepared.manifest;
        let name = &manifest.name;
        let current = self.current(name).ok();
        let before = current.as_ref().map(|version| &*version.manifest);
        let before_needs = before.map(|it| &it.needs);
        let source = &prepared.code.source;
        let mut question = Question::new(before_needs, &manifest.needs, source)?;
        if let Some(current) = &current {
            let old = self.source(name, current.number).await.unwrap_or_default();
            let is_same_code = old == *source;
            if is_same_code && current.manifest.needs == manifest.needs {
                // The user has already agreed to exactly this.
                return None;
            }
            question.changes = other_changes(before, manifest);
            if is_same_code {
                question
                    .changes
                    .push("Wants something else than before, although its code is the same".into());
            } else {
                let (words, diff) = compare_code(&old, source);
                question.changes.push(words);
                question.diff = diff;
            }
        }
        Some(Question {
            extension: name.clone(),
            description: manifest.description.clone(),
            version: self.next_number(name).await,
            fingerprint: prepared.fingerprint.clone(),
            ..question
        })
    }

    /// The number that the next version gets.
    async fn next_number(self: &Arc<Self>, name: &str) -> u32 {
        let (inner, name) = (self.clone(), name.to_owned());
        let number = self.block(move || inner.store.next_number(&name)).await;
        number.unwrap_or(1)
    }

    /// Whether the user has had an extension with this name and doesn't want it any more.
    pub async fn was_removed(self: &Arc<Self>, name: &str) -> bool {
        self.newest(name).is_none() && self.next_number(name).await > 1
    }

    pub async fn publish(
        self: &Arc<Self>,
        prepared: &Arc<Prepared>,
        author: &Author,
        change: &str,
        known: Option<u32>,
    ) -> Result<Published, String> {
        let name = prepared.manifest.name.clone();
        let (prepared, change) = (prepared.clone(), change.trim().to_owned());
        let author = serde_json::to_string(author).unwrap_or_default();
        let checked = self.programs.fingerprint().unwrap_or_default();
        let published = self.change(&name, move |store| {
            let new = NewVersion {
                name: &prepared.manifest.name,
                author: &author,
                change: &change,
                manifest: &prepared.manifest_json,
                code: &prepared.code,
                checked: &checked,
            };
            store.publish(&new, known, now())
        });
        match published.await? {
            Some(version) => Ok(Published::Version(version)),
            None => {
                let newest = self.newest(&name);
                let newest = newest.map_or(0, |(newest, _)| newest);
                Ok(Published::Conflict { newest })
            }
        }
    }
}

/// The panels that an author wants to see: how a test has left them that has failed, then how they
/// look at the beginning, and then how all other tests have left them.
fn looks(tested: &Tested) -> Vec<Look> {
    let has_failed = |test: &str| tested.failed.iter().any(|failed| failed.name == test);
    let after = |wanted: bool| {
        let views = tested.views.iter().filter(move |view| view.is_last);
        let views = views.filter(move |view| has_failed(&view.test) == wanted);
        views.map(move |view| {
            let how = if wanted { ", which has failed" } else { "" };
            let (panel, test) = (&view.panel, &view.test);
            let about = format!("The panel `{panel}` after the test \"{test}\"{how}");
            (about, view.tree.get(), None)
        })
    };
    let first = tested.panels.iter().map(|(panel, tree)| {
        let about = format!("The panel `{panel}` at the beginning");
        (about, tree.get(), Some(panel.clone()))
    });
    let mut looks: Vec<Look> = Vec::new();
    for (about, tree, start_of) in after(true).chain(first).chain(after(false)) {
        let is_new = looks.iter().all(|look| look.tree != tree);
        if is_new && looks.len() < MOST_LOOKS && Part::read(tree).is_ok() {
            looks.push(Look {
                about,
                tree: tree.to_owned(),
                start_of,
            });
        }
    }
    looks
}

/// How near the tests have come to the limit for computing. Whoever writes something that computes
/// would have to find that out otherwise.
fn longest_time(times: &[TestTime]) -> Option<String> {
    /// Nobody has to think about less.
    const WORTH_IT: u64 = 25;
    let longest = times.iter().max_by_key(|time| time.longest);
    let TestTime { test, longest, all } = longest.filter(|it| it.longest >= WORTH_IT)?;
    let most = TURN_TIME.as_millis();
    let more = match all > longest {
        true => format!(", and {all} ms altogether"),
        false => String::new(),
    };
    Some(format!(
        "The longest that your code has computed without a break is {longest} ms, in the test \
         \"{test}\"{more}. {most} ms are possible, but from about 300 ms on, a user notices that \
         nothing happens."
    ))
}

/// A drawing gets smaller if it's wider than its place, together with everything in it.
fn too_wide(panel: &str, part: &Part) -> Option<String> {
    let mut worst: Option<(f64, f64)> = None;
    part.each(&mut |part| {
        let Part::Drawing { width, shapes, .. } = part else {
            return;
        };
        let sizes = shapes.iter().filter_map(|shape| match &shape.form {
            Form::Text { size, .. } => Some(size.unwrap_or(TEXT_SIZE)),
            _ => None,
        });
        let smallest = sizes.fold(f64::INFINITY, f64::min) * (PANEL / width).min(1.0);
        if smallest < READABLE && worst.is_none_or(|(_, size)| smallest < size) {
            worst = Some((*width, smallest));
        }
    });
    let (width, size) = worst?;
    Some(format!(
        "The panel `{panel}` has a drawing with a width of {width:.0}, but a panel usually has \
         about {PANEL}. Everything in it gets smaller then, and its text would only have a size of \
         {size:.0}. Draw it narrower, with fewer labels if they'd touch each other."
    ))
}

/// Whoever uses the keyboard can't get to another cell of a board then, unless `onKey` does that.
fn without_arrows(manifest: &Manifest, panel: &str, part: &Part) -> Option<String> {
    let mut fixed = None;
    part.each(&mut |part| match part {
        Part::Board(board) if board.fixed => fixed = Some(&board.id),
        _ => {}
    });
    let board = fixed?;
    let why = format!("because the board `{board}` has `selected` without `onSelect`");
    let mut panels = manifest.panels.iter();
    let has_keys = panels.any(|it| it.name == panel && it.keys);
    Some(match has_keys {
        true => format!("In the panel `{panel}`, the arrows go to `onKey`, {why}."),
        false => format!("In the panel `{panel}`, the arrows do nothing, {why}."),
    })
}

/// Keys that something else has already. The author would tell the user about them for nothing. Says
/// who doesn't get one, and why.
fn keys_without_effect(manifest: &Manifest, live: &[Arc<Version>]) -> (Vec<String>, Vec<String>) {
    let others = live.iter().filter(|other| *other.name != *manifest.name);
    let others = others.flat_map(|other| {
        let keys = other.manifest.keys();
        keys.map(|(_, key)| (keys::ordered(key), format!("the extension {}", other.name)))
    });
    let mut known: BTreeMap<String, String> = others.collect();
    let (mut without, mut notes) = (Vec::new(), Vec::new());
    for (what, key) in manifest.keys() {
        let ordered = keys::ordered(key);
        if keys::is_taken(key) {
            without.push(what.clone());
            let why = match keys::types(key) {
                true => "types a character on a Mac",
                false => "does something else in Sepulkit's window",
            };
            notes.push(format!(
                "`{key}` {why}, so {what} doesn't get it. Choose another key."
            ));
        } else if let Some(other) = known.get(&ordered) {
            without.push(what.clone());
            notes.push(format!(
                "Only one of these gets the key `{key}`: {other} or {what}. Choose another one."
            ));
        }
        known.insert(ordered, what);
    }
    (without, notes)
}

fn cannot_start(problem: String) -> Failure {
    Failure::new(FailureKind::Died, problem)
}

/// Adds to a stack what's written in the first places of it that are in this file.
fn with_code(stack: &str, source: &str, file: &str) -> String {
    /// The place itself, and who has called that.
    const MOST: usize = 2;
    let mut left = MOST;
    let start = format!("{file}:");
    let lines = stack.lines().map(|line| {
        let place = line.split_once(&start).map(|(_, place)| place);
        let number = place.and_then(|place| place.split(':').next()?.parse().ok());
        match number.and_then(|number| code_in(source, number)) {
            Some(code) if left > 0 => {
                left -= 1;
                format!("{line}\n  > {code}")
            }
            _ => line.to_owned(),
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// What's in this line, counted from 1.
fn code_in(source: &str, line: usize) -> Option<String> {
    let code = source.lines().nth(line.saturating_sub(1))?.trim();
    let short: String = code.chars().take(160).collect();
    Some(short).filter(|code| !code.is_empty())
}

/// A mistake with its place and the line that it's in.
fn show(problem: &Problem, source: &str, file: &str) -> String {
    let Problem {
        line,
        column,
        message,
        hint,
        ..
    } = problem;
    let mut text = format!("{file}:{line}:{column}: {message}");
    if let Some(code) = code_in(source, *line) {
        let _ = write!(text, "\n  > {code}");
    }
    if let Some(hint) = hint {
        let _ = write!(text, "\n  {hint}");
    }
    text
}
