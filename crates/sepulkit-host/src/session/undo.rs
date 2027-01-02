//! Takes back what an agent has done in a file, if somebody wants that, or puts it back again. `sepulkit-changes` says what
//! that means for the file, and does it.
//!
//! It happens on the disk first, and then the session hears of it. If the host dies in between, the file is as it should
//! be, and the safety net has what was in it. Only the list doesn't know that yet.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, mpsc},
};

use ahp_types::errors::ahp_error_codes as ahp;
use sepulkit_changes::{
    disk::{Disk, Problem, Wish},
    look::{Name, path_of},
    report::Report,
    rules::{Evidence, Piece, Spot, Undone},
    undo::{self, No, What},
    words,
};
use sepulkit_core::{
    agent::{Changed, Delivery, Input, Prompt},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{Author, Part, UserMessage},
};
use sepulkit_link::changes::{Undid, Undo};
use sepulkit_store::StoreError;
use serde_json::{Value, json};

use super::{
    Job,
    changes::{self, after_undo, around, report_in},
    open::Open,
};
use crate::{
    content::{Content, Talk},
    host::Host,
    names,
    rpc::Fault,
};

/// Something has changed on the disk, and now the session has to know it.
pub struct Done {
    undone: Undone,
    path: PathBuf,
    project: PathBuf,
    /// The turn that it was about, or the first one if there are several.
    first: PromptId,
    /// What was known about it until now. `None` if it's still running, because then, it says that at its end.
    about: Option<(Changed, Report)>,
    /// What the agent hears about it. `None` if it has done that itself.
    note: Option<String>,
}

/// A turn, and what's known about it.
struct Turn {
    /// The first one if it's about several.
    first: PromptId,
    /// How it's saved. `None` if it's still running.
    changed: Option<Changed>,
    report: Report,
}

/// Why nothing has happened.
enum Stop {
    /// In words for people.
    Because(String),
    Failed(Fault),
}

impl From<Fault> for Stop {
    fn from(fault: Fault) -> Self {
        Self::Failed(fault)
    }
}

impl From<StoreError> for Stop {
    fn from(problem: StoreError) -> Self {
        Self::Failed(problem.into())
    }
}

/// `call` is the one in [`Undo::call`]. Blocks.
pub fn undo(
    host: &Arc<Host>,
    session: SessionId,
    params: &Undo,
    call: Option<ExecutionId>,
    by: Option<GrantId>,
) -> Result<Undid, Fault> {
    // One after the other. Otherwise, a second click would find what the first one has left.
    let _turn = host.undoing.lock().unwrap_or_else(PoisonError::into_inner);
    match undo_now(host, session, params, call, by) {
        Ok(undid) => Ok(undid),
        Err(Stop::Because(text)) => Ok(Undid::Stopped { text, lines: None }),
        Err(Stop::Failed(fault)) => Err(fault),
    }
}

fn undo_now(
    host: &Arc<Host>,
    session: SessionId,
    params: &Undo,
    call: Option<ExecutionId>,
    by: Option<GrantId>,
) -> Result<Undid, Stop> {
    let turns = turns(host, session, params, call)?;
    let (at, name) = choose(&turns, params)?;
    let reports: Vec<Report> = turns.iter().map(|turn| turn.report.clone()).collect();
    let report = &reports[at];
    let (evidence, file) = (&report.evidence, around(report).name(&name));
    if turns[at].changed.is_none() && call.is_none() {
        // What people see of it can change under their hands.
        return Err(Stop::Because(format!(
            "The agent has changed {} in a turn that's still running. So tell it what you don't want, or wait until \
             it's done.",
            words::code(&file)
        )));
    }
    let what = what(params, evidence, &name)?;
    let mut is_sure = params.is_sure;
    if let Some(call) = call {
        is_sure &= may_change(host, session, call, &path_of(&name, report.top.as_ref()))?;
    }
    // All of that may have taken a while.
    host.devices.check(by)?;
    let does = if params.puts_back { "redo" } else { "undo" };
    let line = params
        .line
        .map(|line| format!(":{line}"))
        .unwrap_or_default();
    let disk = Disk {
        git: host.git.clone(),
        net: &host.saved,
        hidden: &host.hidden,
    };
    let done = disk.undo(&Wish {
        reports: &reports,
        at,
        name: &name,
        what,
        is_sure,
        session: session.to_string(),
        command: format!("sepulkit changes --{does} {file}{line}"),
    });
    let undone = match done {
        Ok(undone) => undone,
        Err(Problem::Failed(why)) => return Err(Stop::Because(why)),
        Err(Problem::No(why)) => {
            let text = words::why_not(evidence, &name, &why);
            let lines = |at: &std::ops::Range<usize>| [at.start as u64 + 1, at.end as u64];
            return Ok(match &why {
                No::Ask(_) => Undid::Asks { text },
                No::Touched(at) | No::Alike(at) => Undid::Stopped {
                    text,
                    lines: (!at.is_empty()).then(|| lines(at)),
                },
                _ => Undid::Stopped { text, lines: None },
            });
        }
    };
    let undone = Undone {
        by_agent: call.is_some(),
        ..undone
    };

    let is_more = params.turn.is_none()
        && turns.iter().enumerate().any(|(index, turn)| {
            let Ok(Some(name)) = find(turn, &params.file) else {
                return false;
            };
            // What an agent has only tried in an earlier turn is nobody's business any more.
            let counts = |it: &Undone| !it.is_detour() || call.is_some() && index == at;
            let mut all = undo::undone(&turn.report.evidence.undone, &name);
            all.any(|it| counts(it) && Some(&it.id) != undone.puts_back.as_ref())
        });
    let turn = turns.into_iter().nth(at).ok_or_else(gone)?;
    let project = PathBuf::from(&turn.report.top);
    let mut after = turn.report.evidence.clone();
    after.undone.push(undone.clone());
    let mut text = words::done(&after, &undone, params.turn.is_none());
    if params.puts_back && is_more {
        text += " Something else there is still taken back, and `--redo` puts that back as well.";
    }
    let list = turn.changed.as_ref().map(|changed| {
        let content = Content::Changes {
            talk: session.into(),
            turn: changed.turn,
            is_whole: false,
        };
        changes::address(&content, after.undone.len())
    });
    let (answer, is_saved) = mpsc::channel();
    let done = Box::new(Done {
        note: call.is_none().then(|| words::note(&after, &undone, &file)),
        path: path_of(&undone.name, &project),
        undone,
        project,
        first: turn.first,
        about: turn.changed.map(|changed| (changed, turn.report)),
    });
    // That's for everybody to know now, even if the device isn't allowed to do anything any more.
    host.sessions
        .send(host, session, Job::Undone { done, answer });
    if !is_saved.recv().is_ok_and(|saved| saved) {
        text += " But that isn't saved with the session yet, so its list doesn't say it.";
    }
    Ok(Undid::Done { text, list })
}

/// What's known about the turns that this can be about, and about all others, because they may know what was in a file.
/// The latest comes last.
fn turns(
    host: &Arc<Host>,
    session: SessionId,
    params: &Undo,
    call: Option<ExecutionId>,
) -> Result<Vec<Turn>, Stop> {
    let talk = Talk::from(session);
    let wanted = params.turn.as_deref().map(names::prompt_id);
    // Nobody has the list of a turn that's still running.
    let now = match wanted {
        Some(_) => None,
        None => changes::running(host, session, call)?,
    };
    let last = match wanted {
        Some(turn) => Some(turn),
        None if now.is_none() => {
            let newest = talk.read(&host.store)?.heads(None, 1)?.pop();
            newest.map(|newest| newest.id)
        }
        None => None,
    };
    if let Some(turn) = last {
        // Maybe somebody is still looking at the files.
        changes::wait(host, talk, turn)?;
    }
    let reader = talk.read(&host.store)?;
    let saved = match &now {
        Some(now) => reader.all_changed(..now.from)?,
        None => reader.all_changed(..)?,
    };
    if let Some(turn) = wanted.filter(|turn| !saved.known.iter().any(|it| it.turn == *turn)) {
        return Err(Stop::Because(match reader.changed(turn)? {
            Some(_) => {
                "The agent has gone on with this since, so there's a newer list of it.".into()
            }
            None => "Nobody has looked at what has changed in this turn.".into(),
        }));
    }
    let saved = saved.known.into_iter().filter_map(|changed| {
        let report = report_in(&changed)?;
        Some(Turn {
            first: changed.from.unwrap_or(changed.turn),
            changed: Some(changed),
            report,
        })
    });
    let now = now.map(|now| Turn {
        first: now.from,
        changed: None,
        report: now.report,
    });
    Ok(saved.chain(now).collect())
}

/// What the file is called in this turn. `None` if it isn't in there.
fn find(turn: &Turn, file: &str) -> Result<Option<Name>, Stop> {
    let found = words::find(&turn.report.evidence, &around(&turn.report), file);
    match found {
        Ok(name) => Ok(Some(name.clone())),
        Err(several) if several.is_empty() => Ok(None),
        Err(several) => {
            let several: Vec<String> = several.iter().map(|it| words::code(it)).collect();
            Err(Stop::Because(format!(
                "{} can be several files: {}.",
                words::code(file),
                several.join(", ")
            )))
        }
    }
}

/// Which turn it's about, and what the file is called there.
fn choose(turns: &[Turn], params: &Undo) -> Result<(usize, Name), Stop> {
    let file = words::code(&params.file);
    if let Some(id) = &params.turn {
        let id = names::prompt_id(id);
        let is_it = |turn: &Turn| turn.changed.as_ref().is_some_and(|it| it.turn == id);
        let at = turns.iter().position(is_it).ok_or_else(gone)?;
        let name = find(&turns[at], &params.file)?;
        let missing = || Stop::Because(format!("{file} isn't in the list of this turn."));
        return Ok((at, name.ok_or_else(missing)?));
    }
    let mut last = None;
    for (at, turn) in turns.iter().enumerate().rev() {
        let Some(name) = find(turn, &params.file)? else {
            continue;
        };
        let evidence = &turn.report.evidence;
        let undone = undo::undone(&evidence.undone, &name).last();
        if params.puts_back {
            let is_there = |line| undo::undone_at(evidence, &name, line).is_some();
            if params.line.is_some_and(is_there) {
                return Ok((at, name));
            }
            let when = undone.map(|it| it.at);
            last = last.max(when.map(|when| (when, at, name)));
            continue;
        }
        let pieces = evidence.files.get(&name).into_iter().flatten();
        // If it's taken back already, this says so. Nobody wants to have it go on with an earlier turn then.
        if undone.is_some() || pieces.into_iter().any(|it: &Piece| it.who.is_own()) {
            return Ok((at, name));
        }
    }
    if let Some((_, at, name)) = last {
        return Ok((at, name));
    }
    Err(Stop::Because(match params.puts_back {
        true => format!("Nothing is taken back in {file}."),
        false => {
            format!("It isn't certain that the agent of this session has ever changed {file}.")
        }
    }))
}

/// What of this file it's about.
fn what(params: &Undo, evidence: &Evidence, name: &Name) -> Result<What, Stop> {
    let file = words::code(&params.file);
    if let Some(line) = params.line.filter(|_| params.puts_back) {
        return match undo::undone_at(evidence, name, line) {
            Some((undone, 1)) => Ok(What::Undone(undone.id.clone())),
            Some(_) => Err(Stop::Because(format!(
                "This change was taken back together with others, so it only comes back with them: `--redo {}`.",
                params.file
            ))),
            None => Err(Stop::Because(format!(
                "Nothing is taken back at line {line} of {file}."
            ))),
        };
    }
    if params.puts_back {
        let last = || undo::undone(&evidence.undone, name).last();
        let id = params.undone.as_deref().map(Into::into);
        let id = id.or_else(|| last().map(|last| last.id.clone()));
        let nothing = || Stop::Because(format!("Nothing is taken back in {file}."));
        return id.map(What::Undone).ok_or_else(nothing);
    }
    if let Some(part) = &params.part {
        return Ok(What::Spot(Spot {
            difference: part.difference,
            head: part.head.as_str().into(),
        }));
    }
    let Some(line) = params.line else {
        return Ok(What::File);
    };
    let spot = undo::spot_at(evidence, name, line).map(What::Spot);
    let missing = || format!("The agent hasn't changed anything at line {line} of {file}.");
    spot.ok_or_else(|| Stop::Because(missing()))
}

/// Whether the user has agreed to what the agent does with this call. If they haven't, there are files that it can't change,
/// because here, nobody asks them.
fn may_change(
    host: &Arc<Host>,
    session: SessionId,
    call: ExecutionId,
    file: &Path,
) -> Result<bool, Stop> {
    let (answer, place) = mpsc::channel();
    host.sessions
        .send(host, session, Job::Place { call, answer });
    let (place, is_allowed) = place.recv().map_err(|_| gone())?;
    if is_allowed {
        return Ok(true);
    }
    let arguments = json!({ "path": file, "content": "" });
    let write = host.tools.get("write").ok_or_else(gone)?;
    let why = match write.check(&arguments, &place) {
        Ok(check) => check.needs_approval,
        Err(why) => Some(why),
    };
    match why {
        Some(why) => Err(Stop::Because(format!(
            "{why} So change it with `edit`, which asks the user."
        ))),
        None => Ok(false),
    }
}

fn gone() -> Fault {
    Fault::new(ahp::NOT_FOUND, "This turn isn't there any more.")
}

impl Open {
    /// Returns whether it's saved.
    pub fn has_undone(&mut self, done: Done) -> bool {
        let Done {
            undone,
            path,
            project,
            first,
            about,
            note,
        } = done;
        let running = self.agent.agent().turn();
        let last = self.chat.turns.last();
        let last = last.map(|turn| names::prompt_id(&turn.id));
        let undone = Undone {
            since: running.or(last),
            was_running: running.is_some(),
            ..undone
        };
        let by = undone.by_agent.then(|| self.summary.title.clone());
        let watcher = &self.changes.watcher;
        watcher.has_undone(&undone, first, path, project, by.as_deref());
        let mut is_saved = true;
        if let Some((changed, mut report)) = about {
            report.evidence.undone.push(undone.clone());
            let changed = after_undo(&changed, &report);
            let summary = changes::summary(self.id.into(), &changed);
            // If the disk has a problem, it's saved as soon as that has passed.
            is_saved = self.pass_on(Input::Changed(Box::new(changed))).is_ok();
            // Otherwise, they would only find the old list.
            if let Some(summary) = summary.filter(|_| is_saved) {
                let action = summary.changed();
                // Here, only the last turn is there. Whoever asks for the others gets them from the disk.
                summary.put_into(&mut self.chat);
                self.host.hub.publish(&self.chat_uri, &action, None);
            }
        }
        if let Some(note) = note {
            self.tell_agent(&undone, note);
        }
        is_saved
    }

    /// Otherwise, it would go on with something that isn't there any more.
    fn tell_agent(&mut self, undone: &Undone, note: String) {
        let id_of = |id: &str| uuid::Uuid::try_parse(id).ok().map(PromptId);
        // If it hasn't heard of the first one yet, it doesn't have to know anything.
        let before = undone.puts_back.as_deref().and_then(id_of);
        let mut waiting = self.agent.agent().waiting().iter();
        if let Some(before) = before.filter(|id| waiting.any(|it| it.id == *id)) {
            self.report(Input::RemovePrompt(before));
            return;
        }
        let Some(id) = id_of(&undone.id) else { return };
        self.report(Input::Prompt(Prompt {
            id,
            message: UserMessage {
                author: Author::Sepulkit,
                parts: vec![Part::Text(note)],
            },
            delivery: Delivery::Note,
            model: None,
            work: None,
            from_agent: false,
            by: None,
            ended: None,
            silent: None,
            missing: None,
            extra: Value::Null,
        }));
    }
}
