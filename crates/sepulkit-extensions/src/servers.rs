//! The programs that a version keeps running, and who uses them.
//!
//! Each belongs to one session. Only one piece of work uses it at a time, from the first time that it reads
//! or writes until its own end. Otherwise, two of them would get each other's answers.

use std::{
    collections::BTreeMap,
    mem,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_core::id::SessionId;
use sepulkit_extension_messages::{Answer, Heard, ProgramId, WishId, WorkId};
use sepulkit_tools::{Kept, Over};
use serde_json::json;

use crate::{fetch::Hidden, wishes::Command};

/// How many an extension can have in a session.
const MOST: usize = 5;

/// How long one stays if nobody uses it, in minutes.
const USUAL_BREAK: f64 = 10.0;
const LONGEST_BREAK: f64 = 600.0;

/// How long the last words of one are kept, in case that somebody still wants to know them.
const LAST_WORDS: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Servers {
    all: BTreeMap<ProgramId, Server>,
    last: ProgramId,
    /// Another version has taken over, so nobody comes back to one of these.
    is_retired: bool,
}

pub struct Server {
    pub session: SessionId,
    pub command: Command,
    /// Where it was started.
    pub folder: PathBuf,
    pub program: Arc<Kept>,
    pub hidden: Hidden,
    /// It has ended, and this knows it.
    pub is_over: bool,
    pub longest_break: Duration,
    /// The work that uses it.
    pub user: Option<WorkId>,
    /// Since when it has no user.
    pub free_since: Instant,
    /// In the order in which they came.
    pub waiting: Vec<Waiting>,
    /// This was stopped while it used the program. So it's only over when the program is.
    pub ends_with: Option<WorkId>,
}

/// Something that a piece of work wants from a program.
pub struct Waiting {
    pub wish: WishId,
    pub work: WorkId,
    pub wanted: Wanted,
}

pub enum Wanted {
    Write(String),
    Read {
        /// Or else all that there is.
        line: bool,
        limit: Duration,
        /// Once it's its turn.
        until: Option<Instant>,
    },
    /// That it has ended.
    Stop,
}

/// What comes next because of a program.
pub enum Step {
    Answer {
        wish: WishId,
        work: WorkId,
        answer: Answer,
    },
    /// It has ended together with this work.
    Ended(WorkId),
}

/// How long a program stays if nobody uses it.
pub fn longest_break(minutes: Option<f64>) -> Duration {
    let minutes = minutes.filter(|it| !it.is_nan()).unwrap_or(USUAL_BREAK);
    Duration::from_secs_f64(minutes.clamp(0.0, LONGEST_BREAK) * 60.0)
}

impl Servers {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// The one that this session already has.
    pub fn find(&self, session: SessionId, command: &Command, folder: &Path) -> Option<ProgramId> {
        let mut all = self.all.iter();
        let found = all.find(|(_, it)| it.is(session, command, folder) && it.program.is_going());
        found.map(|(id, _)| *id)
    }

    pub fn command(&self, id: ProgramId) -> Option<Command> {
        Some(self.all.get(&id)?.command.clone())
    }

    /// The number for the next one, if there's room for it.
    pub fn make_room(
        &mut self,
        session: SessionId,
        command: &Command,
        folder: &Path,
    ) -> Result<ProgramId, String> {
        // Whoever starts one again doesn't want to hear any more how the last one has ended.
        let is_over = |it: &Server| it.is_unused() && !it.program.is_going();
        self.all
            .retain(|_, it| !(it.is(session, command, folder) && is_over(it)));
        let mut running = self.all.values();
        let running = running.by_ref().filter(|it| it.session == session);
        let running: Vec<_> = running.filter(|it| it.program.is_going()).collect();
        if running.len() >= MOST {
            let lines = running.iter().map(|it| it.command.line());
            return Err(format!(
                "An extension can have {MOST} programs at once in a session, and these are running: {}. \
                 Stop one of them first.",
                lines.collect::<Vec<_>>().join(", ")
            ));
        }
        self.last += 1;
        Ok(self.last)
    }

    pub fn add(&mut self, id: ProgramId, server: Server) {
        self.all.insert(id, server);
    }

    /// Somebody in this session wants something from it. [`next`](Self::next) says what comes of that.
    pub fn want(
        &mut self,
        id: ProgramId,
        session: SessionId,
        waiting: Waiting,
    ) -> Result<(), String> {
        let Some(server) = self.all.get_mut(&id) else {
            return Err(
                "This program isn't there any more. `session.start` starts it again.".into(),
            );
        };
        if server.session != session {
            return Err(
                "This program belongs to another session. `session.start` gets the one of this session."
                    .into(),
            );
        }
        if let Wanted::Stop = waiting.wanted {
            // That doesn't wait until it's its turn.
            server.program.stop();
        }
        server.waiting.push(waiting);
        Ok(())
    }

    /// What can happen with this program now.
    pub fn next(&mut self, id: ProgramId) -> Option<Step> {
        self.all.get_mut(&id)?.next()
    }

    /// This work has its result. So nobody waits for anything that it still wants to read. Returns how
    /// much that was.
    pub fn forget_reads(&mut self, work: WorkId) -> usize {
        let is_read = |it: &Waiting| matches!(it.wanted, Wanted::Read { .. });
        self.forget(|it| it.work == work && is_read(it))
    }

    fn forget(&mut self, is_over: impl Fn(&Waiting) -> bool) -> usize {
        let of_each = self.all.values_mut().map(|server| {
            let before = server.waiting.len();
            server.waiting.retain(|it| !is_over(it));
            before - server.waiting.len()
        });
        of_each.sum()
    }

    /// Nothing happens any more of what this work still wants. Returns how much that was.
    pub fn forget_all(&mut self, work: WorkId) -> usize {
        self.forget(|it| it.work == work)
    }

    /// Ends the programs that this work uses, because it was stopped itself. Returns for how many of them it
    /// has to wait.
    pub fn end_with(&mut self, work: WorkId) -> usize {
        let mut count = 0;
        for server in self.all.values_mut() {
            if server.user == Some(work) && server.program.end().is_none() {
                server.program.stop();
                server.ends_with = Some(work);
                count += 1;
            }
        }
        count
    }

    /// This work is over. Returns the programs that others have waited for.
    pub fn release(&mut self, work: WorkId) -> Vec<ProgramId> {
        let mut wanted = Vec::new();
        let is_retired = self.is_retired;
        self.all.retain(|id, server| {
            if server.user == Some(work) {
                server.user = None;
                server.free_since = Instant::now();
                if !server.waiting.is_empty() {
                    wanted.push(*id);
                }
            }
            !is_retired || !server.is_unused()
        });
        wanted
    }

    pub fn retire(&mut self) {
        self.is_retired = true;
        self.all.retain(|_, server| !server.is_unused());
    }

    /// When to look at them again.
    pub fn next_time(&self) -> Option<Instant> {
        self.all.values().filter_map(Server::next_time).min()
    }

    /// Ends what nobody has used for a long time. Returns those where somebody has waited for too long.
    pub fn on_time(&mut self, now: Instant) -> Vec<ProgramId> {
        let is_due = |server: &Server| server.next_time().is_some_and(|at| at <= now);
        self.all
            .retain(|_, server| !(server.is_unused() && is_due(server)));
        let due = self.all.iter().filter(|(_, server)| is_due(server));
        due.map(|(id, _)| *id).collect()
    }
}

impl Server {
    fn is(&self, session: SessionId, command: &Command, folder: &Path) -> bool {
        self.session == session && self.command == *command && self.folder == folder
    }

    fn is_unused(&self) -> bool {
        self.user.is_none() && self.waiting.is_empty()
    }

    fn next_time(&self) -> Option<Instant> {
        if self.is_unused() {
            let longest = match self.program.is_going() {
                true => self.longest_break,
                false => self.longest_break.min(LAST_WORDS),
            };
            return Some(self.free_since + longest);
        }
        let waiting = self.waiting.iter().filter_map(|it| match it.wanted {
            Wanted::Read { until, .. } => until,
            Wanted::Write(_) | Wanted::Stop => None,
        });
        waiting.min()
    }

    fn next(&mut self) -> Option<Step> {
        if self.program.end().is_some() {
            if !mem::replace(&mut self.is_over, true) && self.is_unused() {
                self.free_since = Instant::now();
            }
            if let Some(work) = self.ends_with.take() {
                return Some(Step::Ended(work));
            }
            let mut waiting = self.waiting.iter();
            if let Some(at) = waiting.position(|it| matches!(it.wanted, Wanted::Stop)) {
                return Some(self.answer(at, Answer::Done(json!(null))));
            }
        }
        let mut waiting = self.waiting.iter();
        let next = waiting.find(|it| !matches!(it.wanted, Wanted::Stop));
        let next = next.map(|it| it.work);
        let user = self.user.or(next)?;
        self.user = Some(user);

        let mut is_reading = false;
        for at in 0..self.waiting.len() {
            let Waiting { work, wanted, .. } = &mut self.waiting[at];
            if *work != user {
                continue;
            }
            let answer = match wanted {
                Wanted::Write(text) => {
                    let written = self.program.write(mem::take(text));
                    Some(match written {
                        Ok(()) => Answer::Done(json!(null)),
                        Err(problem) => Answer::Failed(self.hidden.hide_in(problem)),
                    })
                }
                // What comes first is for the one before.
                Wanted::Read { .. } if is_reading => None,
                Wanted::Read { line, limit, until } => {
                    is_reading = true;
                    let (line, limit, now) = (*line, *limit, Instant::now());
                    let is_late = *until.get_or_insert(now + limit) <= now;
                    self.read(line, is_late.then_some(limit))
                }
                Wanted::Stop => None,
            };
            if let Some(answer) = answer {
                return Some(self.answer(at, answer));
            }
        }
        None
    }

    fn answer(&mut self, at: usize, answer: Answer) -> Step {
        let Waiting { wish, work, .. } = self.waiting.remove(at);
        Step::Answer { wish, work, answer }
    }

    /// What it has written. `None` if there's nothing yet and it's worth waiting. `late` is how long somebody
    /// has waited if that was long enough.
    fn read(&self, line: bool, late: Option<Duration>) -> Option<Answer> {
        let program = &self.program;
        let mut problem = None;
        let text = match line {
            true => match program.take_line() {
                Some(Ok(line)) => line,
                Some(Err(problem)) => return Some(Answer::Failed(problem)),
                None if program.is_through() => {
                    problem = program.how_it_ended();
                    String::new()
                }
                None => {
                    let limit = late?.as_secs_f64();
                    program.stop();
                    return Some(Answer::Failed(self.hidden.hide_in(format!(
                        "{} was stopped, because it hasn't written a line for {limit} s.{}",
                        self.command.line(),
                        last_errors(&program.errors())
                    ))));
                }
            },
            false => {
                let text = program.take_all();
                if text.is_empty() && !program.is_through() {
                    late?;
                }
                text
            }
        };
        let exit_code = program.end().filter(|_| program.is_through());
        let heard = Heard {
            text: self.hidden.hide_in(text),
            exit_code: exit_code.map(|end| match end {
                Over::Exited(code) => code,
                Over::Stopped | Over::Failed(_) => -1,
            }),
            stderr: self.hidden.hide_in(program.errors()),
            problem: problem.map(|problem| self.hidden.hide_in(problem)),
        };
        Some(Answer::Done(json!(heard)))
    }
}

fn last_errors(errors: &str) -> String {
    match errors.trim() {
        "" => String::new(),
        errors => format!(" The last that it has written to stderr:\n{errors}"),
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The list of those that the user sees has it, too, so it wouldn't end by itself.
        self.program.dismiss();
    }
}
