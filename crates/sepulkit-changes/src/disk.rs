//! Takes something back on the disk, or puts it back again.
//!
//! What should become of a file, [`decide`] says. Here, it happens, and whatever else is going on does no harm:
//!
//! - A file changes in one step. If somebody else has written into it since it was read, all of this begins again.
//! - What's in it now goes to the safety net first. If that isn't possible, nothing happens.
//! - A link never leads anywhere else.
//!
//! All of it blocks.

use std::{
    cell::RefCell,
    collections::HashMap,
    fs::{self, Permissions},
    io,
    path::Path,
    time::SystemTime,
};

use sepulkit_core::id::ExecutionId;
use sepulkit_paths as paths;
use sepulkit_saved::{About, Entry, Store};
use sepulkit_tools::{
    Hidden,
    files::{self, Permit, Trouble, explain},
};

use crate::{
    back::Text,
    contents::Contents,
    git::{Checkout, Git, Kind, Stop},
    look::{Project, name_of, path_of},
    report::Report,
    rules::{Piece, Undone},
    state::{File, State, is_same},
    undo::{Goal, No, Plan, What, decide},
};

/// How often it begins again if somebody else is faster.
const TRIES: usize = 3;

pub struct Disk<'a> {
    pub git: Git,
    /// The safety net.
    pub net: &'a Store,
    /// What mustn't be in what this returns, because that's saved and shown.
    pub hidden: &'a Hidden,
}

/// What somebody wants.
pub struct Wish<'a> {
    /// What's known about the turns of a session, one after the other, and which one of them this is about.
    pub reports: &'a [Report],
    pub at: usize,
    /// As it's called in there.
    pub name: &'a str,
    pub what: What,
    /// See [`No::Ask`].
    pub is_sure: bool,
    /// The safety net shows these to people.
    pub session: String,
    pub command: String,
}

/// Why nothing has happened.
#[derive(Debug)]
pub enum Problem {
    No(No),
    /// The disk is the reason, in words for people.
    Failed(String),
}

/// How far it has come.
enum Step {
    No(No),
    /// There's another content in the file now.
    Written {
        plan: Plan,
        before: Option<Vec<u8>>,
        after: Vec<u8>,
        permissions: Option<Permissions>,
    },
    /// The file with this content still has to go.
    Goes {
        plan: Plan,
        before: Vec<u8>,
    },
}

impl Disk<'_> {
    pub fn undo(&self, wish: &Wish) -> Result<Undone, Problem> {
        let failed =
            |problem: io::Error| Problem::Failed(format!("{}: {}", wish.name, explain(problem)));
        let top = paths::real(Path::new(&wish.reports[wish.at].top)).map_err(failed)?;
        let path = path_of(wish.name, &top);
        if fs::symlink_metadata(&path).is_ok_and(|about| about.is_symlink()) {
            return Err(Problem::No(No::IsLink));
        }
        let path = paths::target(&path).map_err(failed)?;
        if *name_of(&path, &top) != *wish.name {
            return Err(Problem::No(No::IsLink));
        }
        let past = Past::new(
            wish,
            Checkout::of(&top, self.git.clone(), Stop::default()).ok(),
        );
        for _ in 0..TRIES {
            let id = ExecutionId::new().to_string();
            let about = || About::new(id.clone(), wish.session.clone(), wish.command.clone(), &top);
            let kept: RefCell<Option<Entry>> = RefCell::default();
            let forget = || kept.take().iter().for_each(|entry| self.net.delete(entry));
            let step = files::change(&path, wish.name, &Permit::default(), |now| {
                // Somebody was faster, so this isn't the first time.
                forget();
                let step = self.step(wish, &past, &path, now);
                let Step::Written { before, after, .. } = &step else {
                    return Ok((None, step));
                };
                if let Some(before) = before {
                    let entry = self.net.keep_content(about(), &path, before);
                    let entry = entry.map_err(|problem| Trouble {
                        text: format!("{}: what's there now can't be saved: {problem}", wish.name),
                        ..Trouble::default()
                    })?;
                    kept.replace(Some(entry));
                }
                Ok((Some(after.clone()), step))
            });
            let step = step.map_err(|trouble| {
                forget();
                Problem::Failed(trouble.text)
            })?;
            let (plan, before, after) = match step {
                Step::No(why) => return Err(Problem::No(why)),
                Step::Written {
                    plan,
                    before,
                    after,
                    permissions,
                } => {
                    if let Some(permissions) = permissions {
                        let _ = fs::set_permissions(&path, permissions);
                    }
                    (plan, before, Some(after))
                }
                Step::Goes { plan, before } => {
                    let taken = self.net.take(about(), &path, |now| *now == *before);
                    if taken.map_err(failed)?.is_none() {
                        continue;
                    }
                    (plan, Some(before), None)
                }
            };
            let contents = [before.as_deref(), after.as_deref()];
            let mut undone = plan.done(&id, wish.name, SystemTime::now().into(), contents);
            let differences = undone.difference.iter_mut();
            differences.for_each(|it| it.hide(self.hidden));
            return Ok(undone);
        }
        let why = "something else keeps changing it";
        Err(Problem::Failed(format!("{}: {why}", wish.name)))
    }

    fn step(&self, wish: &Wish, past: &Past, path: &Path, now: Option<Vec<u8>>) -> Step {
        let mut contents = past.contents();
        now.iter().for_each(|bytes| contents.add(bytes));
        let evidence = &past.report.evidence;
        let plan = decide(
            evidence,
            wish.name,
            &wish.what,
            wish.is_sure,
            now.as_deref(),
            &mut contents,
        );
        let plan = match plan {
            Ok(plan) => plan,
            Err(why) => return Step::No(why),
        };
        let (after, permissions) = match &plan.goal {
            Goal::Nothing => {
                return match now {
                    Some(before) => Step::Goes { plan, before },
                    None => Step::No(No::AsBefore),
                };
            }
            // Git keeps links as if they were texts.
            _ if past.was_link() => return Step::No(No::IsLink),
            Goal::Content(bytes) => (bytes.clone(), None),
            Goal::File(file, text) => match self.find(path, file, past) {
                Some(found) => found,
                None => match text {
                    Some(text) => (text.clone(), None),
                    None => return Step::No(No::Unknown),
                },
            },
        };
        if now.as_ref() == Some(&after) {
            return Step::No(No::AsBefore);
        }
        Step::Written {
            plan,
            before: now,
            after,
            permissions,
        }
    }

    /// Exactly this file, as far as somebody still has it. It can be anything, not only text.
    fn find(
        &self,
        path: &Path,
        file: &File,
        past: &Past,
    ) -> Option<(Vec<u8>, Option<Permissions>)> {
        let wanted = Some(file.clone());
        let kept = self.net.versions(path).into_iter().find_map(|kept| {
            let bytes = fs::read(&kept.place).ok()?;
            is_same(&Some(File::on_disk(&bytes)), &wanted).then(|| {
                let about = fs::metadata(&kept.place).ok();
                let permissions = about.filter(|_| cfg!(unix)).map(|it| it.permissions());
                (bytes, permissions)
            })
        });
        kept.or_else(|| {
            let mut commits = past.commits.iter().copied();
            commits.find_map(|commit| {
                let is_it = is_same(&past.in_commit(commit), &wanted);
                let mut bytes = is_it.then(|| past.as_written(commit)).flatten()?;
                if file.in_commit {
                    // Its lines may have ended in another way than Git would write them.
                    let text = Text::new(&bytes)?.with_any_ends();
                    bytes = text.exactly(file)?.bytes();
                }
                Some((bytes, past.permissions(commit)))
            })
        })
    }
}

/// Where old contents come from.
struct Past<'a> {
    name: &'a str,
    /// The one that it's about, and then all others that know this file by the same name.
    report: &'a Report,
    others: Vec<&'a Report>,
    /// Those that had the file when a turn began, as far as anybody knows. The one of this turn is the first, or if nobody
    /// knows whether it had the file, the last.
    commits: Vec<&'a str>,
    checkout: RefCell<Option<Checkout>>,
    known: RefCell<HashMap<&'a str, State>>,
}

impl<'a> Past<'a> {
    fn new(wish: &Wish<'a>, checkout: Option<Checkout>) -> Self {
        let (name, report) = (wish.name, &wish.reports[wish.at]);
        let others = wish.reports.iter().enumerate();
        let others = others.filter(|(at, it)| *at != wish.at && it.top == report.top);
        let others = others.map(|(_, it)| it);
        let others: Vec<&Report> = others
            .filter(|it| it.evidence.files.contains_key(name))
            .collect();
        let mut commits: Vec<&str> = Vec::new();
        // The nearest ones first.
        for it in [report].into_iter().chain(others.iter().rev().copied()) {
            let has_it = first(it, name).is_some_and(|piece| is_from_git(&piece.before));
            let commit = it.evidence.commit.as_deref().filter(|_| has_it);
            commits.extend(commit.filter(|commit| !commits.contains(commit)));
        }
        // If the agent was faster than the first look, nobody could say that. So this is worth a try.
        let commit = report.evidence.commit.as_deref();
        commits.extend(commit.filter(|commit| !commits.contains(commit)));
        Self {
            name,
            report,
            others,
            commits,
            checkout: RefCell::new(checkout),
            known: RefCell::default(),
        }
    }

    fn contents(&self) -> Contents<'_> {
        let mut contents = Contents::default();
        for it in [self.report].into_iter().chain(self.others.iter().copied()) {
            contents.add_turn(&it.evidence, self.name);
        }
        for commit in &self.commits {
            contents.add_from_git(|| {
                let text = self.in_commit(commit)?.text?;
                Some(text.as_bytes().to_vec())
            });
        }
        contents
    }

    fn in_commit(&self, commit: &'a str) -> State {
        if let Some(known) = self.known.borrow().get(commit) {
            return known.clone();
        }
        let mut checkout = self.checkout.borrow_mut();
        let found = checkout.as_mut().and_then(|checkout| {
            let found = checkout.in_commit(&Some(commit.into()), &[self.name.into()]);
            found.ok()?.pop()?
        });
        self.known.borrow_mut().insert(commit, found.clone());
        found
    }

    fn as_written(&self, commit: &str) -> Option<Vec<u8>> {
        let checkout = self.checkout.borrow();
        checkout.as_ref()?.as_written(commit, self.name).ok()?
    }

    fn kind(&self, commit: &str) -> Option<Kind> {
        let checkout = self.checkout.borrow();
        checkout.as_ref()?.kind(commit, self.name).ok()?
    }

    /// Whether it was a link before the turn.
    fn was_link(&self) -> bool {
        let is_from_git = first(self.report, self.name).is_some_and(|it| is_from_git(&it.before));
        let commit = self.commits.first().filter(|_| is_from_git);
        commit.is_some_and(|commit| self.kind(commit) == Some(Kind::Other))
    }

    /// Of a new file for something that everybody can run.
    #[cfg(unix)]
    fn permissions(&self, commit: &str) -> Option<Permissions> {
        use std::os::unix::fs::PermissionsExt;
        (self.kind(commit) == Some(Kind::Program)).then(|| Permissions::from_mode(0o755))
    }

    #[cfg(not(unix))]
    fn permissions(&self, _: &str) -> Option<Permissions> {
        None
    }
}

/// What has happened to a file first.
fn first<'a>(report: &'a Report, name: &str) -> Option<&'a Piece> {
    report.evidence.files.get(name)?.first()
}

/// Whether it was the same as in the last commit.
fn is_from_git(state: &State) -> bool {
    let file = state.as_ref();
    file.is_some_and(|it| it.in_commit || it.on_windows.is_some() || it.hash.is_none())
}
