//! Takes back what an agent has done in a file, if somebody wants that, or puts it back again. `sepulkit-changes` says what
//! that means for the file, and does it.
//!
//! It happens on the disk first, and then the session hears of it. If the host dies in between, the file is as it should
//! be, and the safety net has what was in it. Only the list doesn't know that yet.

use std::{
    path::PathBuf,
    sync::{Arc, PoisonError, mpsc},
};

use ahp_types::errors::ahp_error_codes as ahp;
use sepulkit_changes::{
    disk::{Disk, Problem, Wish},
    look::{Name, path_of},
    report::Report,
    rules::{Evidence, Spot, Undone},
    undo::{self, No, What},
    watch::UntilNow,
    words,
};
use sepulkit_core::{
    agent::{Changed, Delivery, Input, Prompt},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{Author, Part, UserMessage},
};
use sepulkit_link::changes::{Undid, Undo};
use serde_json::Value;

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
    /// What was known about its turn until now. `None` if that's still running, because then, it says it at its end.
    about: Option<(Changed, Report)>,
    /// What the agent hears about it. `None` if it has done that itself.
    note: Option<String>,
}

/// A turn, and what's known about it. If it's still running, nobody has saved that yet.
struct Turn {
    changed: Option<Changed>,
    report: Report,
}

/// `call` is the one in [`Undo::call`]. Blocks.
pub fn undo(
    host: &Arc<Host>,
    session: SessionId,
    params: &Undo,
    call: Option<ExecutionId>,
    by: Option<GrantId>,
) -> Result<Undid, Fault> {
    let stopped = |text: String| Ok(Undid::Stopped { text, lines: None });
    // One after the other. Otherwise, a second click would find what the first one has left.
    let _turn = host.undoing.lock().unwrap_or_else(PoisonError::into_inner);
    let turns = turns(host, session, params, call)?;
    // All of that may have taken a while.
    host.devices.check(by)?;
    let (at, name) = match choose(&turns, params) {
        Ok(chosen) => chosen,
        Err(why) => return stopped(why),
    };
    let reports: Vec<Report> = turns.iter().map(|turn| turn.report.clone()).collect();
    let report = &reports[at];
    let (evidence, file) = (&report.evidence, around(report).name(&name));
    let what = match what(params, evidence, &name) {
        Ok(what) => what,
        Err(why) => return stopped(why),
    };
    let does = if params.puts_back { "redo" } else { "undo" };
    let line = params
        .line
        .map(|line| format!(":{line}"))
        .unwrap_or_default();
    let disk = Disk {
        git: host.git.clone(),
        net: &host.saved,
    };
    let done = disk.undo(&Wish {
        reports: &reports,
        at,
        name: &name,
        what,
        is_sure: params.is_sure && call.is_none(),
        session: session.to_string(),
        command: format!("sepulkit changes --{does} {file}{line}"),
    });
    let undone = match done {
        Ok(undone) => undone,
        Err(Problem::Failed(why)) => return stopped(why),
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

    let Turn { changed, report } = turns.into_iter().nth(at).ok_or_else(gone)?;
    let project = PathBuf::from(&report.top);
    let mut after = report.evidence.clone();
    after.undone.push(undone.clone());
    let mut text = words::done(&after, &undone);
    let list = changed.as_ref().map(|changed| {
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
        about: changed.map(|changed| (changed, report)),
    });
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
) -> Result<Vec<Turn>, Fault> {
    let talk = Talk::from(session);
    let wanted = params.turn.as_deref().map(names::prompt_id);
    // If it's about a certain turn, that one has ended.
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
        Some(UntilNow { from, .. }) => reader.all_changed(..*from)?,
        None => reader.all_changed(..)?,
    };
    let saved = saved.known.into_iter().filter_map(|changed| {
        let report = report_in(&changed)?;
        Some(Turn {
            changed: Some(changed),
            report,
        })
    });
    let now = now.map(|now| Turn {
        changed: None,
        report: now.report,
    });
    Ok(saved.chain(now).collect())
}

/// Which turn it's about, and what the file is called there. The error is for people.
fn choose(turns: &[Turn], params: &Undo) -> Result<(usize, Name), String> {
    let file = words::code(&params.file);
    let find = |turn: &Turn| {
        let found = words::find(&turn.report.evidence, &around(&turn.report), &params.file);
        found.cloned().map_err(|several| {
            let several: Vec<String> = several.iter().map(|it| words::code(it)).collect();
            (!several.is_empty())
                .then(|| format!("{file} can be several files: {}.", several.join(", ")))
        })
    };
    if let Some(id) = &params.turn {
        let id = names::prompt_id(id);
        let is_it = |turn: &Turn| turn.changed.as_ref().is_some_and(|it| it.turn == id);
        let at = turns.iter().position(is_it);
        let at = at.ok_or("Nobody has looked at what has changed in this turn.")?;
        let name = find(&turns[at]);
        let name =
            name.map_err(|why| why.unwrap_or(format!("{file} isn't in the list of this turn.")));
        return Ok((at, name?));
    }
    for (at, turn) in turns.iter().enumerate().rev() {
        let evidence = &turn.report.evidence;
        match find(turn) {
            Err(None) => {}
            Err(Some(several)) => return Err(several),
            Ok(name) => {
                let is_it = match params.puts_back {
                    true => undo::undone(&evidence.undone, &name).next().is_some(),
                    false => evidence.files[&name].iter().any(|it| it.who.is_own()),
                };
                if is_it {
                    return Ok((at, name));
                }
            }
        }
    }
    Err(match params.puts_back {
        true => format!("Nothing is taken back in {file}."),
        false => {
            format!("It isn't certain that the agent of this session has ever changed {file}.")
        }
    })
}

/// What of this file it's about. The error is for people.
fn what(params: &Undo, evidence: &Evidence, name: &Name) -> Result<What, String> {
    // In sentences, it has the same name that the person has used.
    let file = words::code(&params.file);
    if params.puts_back {
        let last = || undo::undone(&evidence.undone, name).last();
        let id = params.undone.as_deref().map(Into::into);
        let id = id.or_else(|| last().map(|last| last.id.clone()));
        return id
            .map(What::Undone)
            .ok_or_else(|| format!("Nothing is taken back in {file}."));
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
    spot.ok_or_else(|| format!("The agent hasn't changed anything at line {line} of {file}."))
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
        let by = note.is_none().then(|| self.summary.title.clone());
        let watcher = &self.changes.watcher;
        watcher.has_undone(&undone, path, project, by.as_deref());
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
