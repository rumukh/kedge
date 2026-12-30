//! What goes on in the background of a session: commands whose calls have returned before their end.
//!
//! The agent knows what goes on there and what follows from each end, and the shell tool looks after
//! the commands. This brings the two together, and shows clients what's there. It also stops what
//! nobody wants any more: whatever is left in an archived session, and what everybody has forgotten.

use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ChatBackgroundWorkRemovedAction, ChatBackgroundWorkSetAction, StateAction},
    state::{BackgroundShellWork, BackgroundWork, SessionStatus},
};
use sepulkit_core::{
    agent::{self, Agent, CallEnd, Input, Stopped},
    id::ExecutionId,
    tool::Background,
};
use sepulkit_link::{
    extension::{BackgroundEnd, BackgroundKind, BackgroundOutput, InBackground},
    files,
};
use sepulkit_tools::Look;

use super::{carry_out::Accepted, open::Open, work};
use crate::{names, rpc::Fault, show::texts};

/// So many looks in a row have to find nothing until a command is forgotten.
const LOOKS: u32 = 24;

/// In bytes. A command can be a whole script.
const LONGEST_COMMAND: usize = 200;

/// Finds out what everybody has forgotten.
#[derive(Default)]
pub struct Watch {
    next_look: Option<Instant>,
    /// When something has happened in the conversation.
    news: Option<Instant>,
    quiet: HashMap<ExecutionId, Quiet>,
}

impl Watch {
    pub fn next_look(&self) -> Option<Instant> {
        self.next_look
    }

    pub fn has_news(&mut self) {
        self.news = Some(Instant::now());
    }
}

/// For how long a command has done hardly anything.
#[derive(Default)]
struct Quiet {
    looks: u32,
    /// How much processor time it had used before that.
    used: Duration,
}

impl Quiet {
    /// Counts looks and not hours, because a computer that sleeps leaves nobody the time to do
    /// anything. Returns whether the command is forgotten.
    fn look(&mut self, look: &Look, pause: Duration, has_news: bool) -> bool {
        let computes = |used: Duration| used.saturating_sub(self.used) >= pause;
        // Some jobs compute for days without a word. If nobody knows, it may be one of them.
        if has_news || look.silence < pause || look.used.is_none_or(computes) {
            *self = Self {
                looks: 0,
                used: look.used.unwrap_or_default(),
            };
            return false;
        }
        self.looks += 1;
        self.looks >= LOOKS
    }
}

impl Open {
    /// Waits for the ends of what this host still runs, although the session was just opened. That's
    /// only so if the last one has crashed.
    pub fn follow(&self, alive: &[ExecutionId]) {
        for call in alive {
            let mut known = self.agent.agent().background().iter();
            if !known.any(|it| it.call == *call) {
                // That it goes on wasn't saved any more, so the agent doesn't know it.
                self.host.ongoing.stop(*call);
            }
            work::follow(&self.host, *call, self.reports.clone());
        }
    }

    /// Ends one, or all. That takes a moment.
    pub fn stop_background(&mut self, only: Option<ExecutionId>, why: Stopped) -> Accepted {
        let all = self.agent.agent().background().iter().map(|it| it.call);
        let calls: Vec<ExecutionId> = all
            .filter(|call| only.is_none_or(|only| only == *call))
            .collect();
        for call in &calls {
            self.report(Input::StopBackground { call: *call, why });
            // The agent only says so when it has saved everything, and that can take as long as it
            // takes.
            self.host.ongoing.stop(*call);
        }
        match calls.is_empty() {
            true => Accepted::Already,
            false => Accepted::Done,
        }
    }

    /// What one of them has printed lately. It may have ended, and its agent doesn't know that yet.
    pub fn read_background(&self, call: ExecutionId) -> Result<BackgroundOutput, Fault> {
        let agent = self.agent.agent();
        let is_running = agent.background().iter().any(|it| it.call == call);
        let look = self.host.ongoing.look(call).filter(|_| is_running);
        let ended = || {
            let is_it = |end: &agent::BackgroundEnd| end.what.call == call;
            let mut notes = agent.waiting().iter();
            let note = notes.find(|note| note.ended.as_deref().is_some_and(is_it))?;
            let text = texts(&note.message.parts);
            // The first line only says what it was.
            Some(
                text.split_once('\n')
                    .map_or("", |(_, output)| output)
                    .to_owned(),
            )
        };
        match look.map(|look| look.output).or_else(ended) {
            Some(text) => Ok(BackgroundOutput { text }),
            None => Err(Fault::invalid("This isn't running any more.")),
        }
    }

    pub fn look_at_background(&mut self) {
        let agent = self.agent.agent();
        let (is_working, background) = (agent.turn().is_some(), agent.background());
        let calls: Vec<ExecutionId> = background.iter().map(|it| it.call).collect();
        if calls.is_empty() {
            self.watch = Watch::default();
            return;
        }
        let is_archived = SessionStatus(self.state.status).contains(SessionStatus::IsArchived);
        if is_archived && !is_working {
            self.stop_background(None, Stopped::Archived);
        }
        let (now, pause) = (Instant::now(), self.host.forget / LOOKS);
        if *self.watch.next_look.get_or_insert(now + pause) > now {
            return;
        }
        self.watch.next_look = Some(now + pause);
        let has_news = is_working || self.watch.news.is_some_and(|at| now - at < pause);
        for call in calls {
            let Some(look) = self.host.ongoing.look(call) else {
                continue;
            };
            let quiet = self.watch.quiet.entry(call).or_default();
            if quiet.look(&look, pause, has_news) {
                self.stop_background(Some(call), Stopped::Forgotten);
            }
        }
    }

    /// For clients that know what Sepulkit adds to AHP.
    pub fn in_background(&self) -> Vec<InBackground> {
        let agent = self.agent.agent();
        let waits_for: Vec<ExecutionId> = agent.waits_for().map(|it| it.call).collect();
        let show = |it: &agent::InBackground, ended| InBackground {
            id: it.call.to_string(),
            kind: match it.kind {
                Background::Server => BackgroundKind::Server,
                Background::Task => BackgroundKind::Task,
            },
            command: first_line(command(it)),
            started_at: names::time(it.since),
            turn: it.turn.map(|turn| turn.to_string()),
            file: it.details["full_output"]
                .as_str()
                .map(|file| files::uri(Path::new(file))),
            wakes: waits_for.contains(&it.call),
            ended,
        };
        let ended = agent.waiting().iter().filter_map(|note| {
            let end = note.ended.as_ref()?;
            Some(show(&end.what, Some(how_it_ended(end)?)))
        });
        let running = agent.background().iter().map(|it| show(it, None));
        let mut all: Vec<InBackground> = ended.chain(running).collect();
        // They keep their places when they end. The IDs say in which order they were started.
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all
    }

    /// The same for everyone else.
    pub fn sync_background(&mut self) {
        let old = self.chat.background_work.iter().flatten();
        let old: Vec<String> = old.filter_map(id_of).map(str::to_owned).collect();
        let new = in_ahp(self.agent.agent());
        for id in &old {
            if !new.iter().any(|it| id_of(it) == Some(id)) {
                let action = ChatBackgroundWorkRemovedAction { id: id.clone() };
                self.tell_chat(StateAction::ChatBackgroundWorkRemoved(action));
            }
        }
        for work in new {
            if !old.iter().any(|id| id_of(&work) == Some(id)) {
                let action = ChatBackgroundWorkSetAction { work };
                self.tell_chat(StateAction::ChatBackgroundWorkSet(action));
            }
        }
    }
}

/// What goes on, as AHP has it in the state of a chat.
pub fn in_ahp(agent: &Agent) -> Vec<BackgroundWork> {
    let all = agent.background().iter().map(|it| {
        BackgroundWork::Shell(BackgroundShellWork {
            id: it.call.to_string(),
            label: it.title.clone(),
            started_at: names::time(it.since),
            meta: None,
            command: command(it).to_owned(),
            terminal: None,
        })
    });
    all.collect()
}

fn id_of(work: &BackgroundWork) -> Option<&str> {
    match work {
        BackgroundWork::Shell(work) => Some(&work.id),
        _ => None,
    }
}

fn command(it: &agent::InBackground) -> &str {
    it.details["command"].as_str().unwrap_or(&it.title)
}

fn first_line(command: &str) -> String {
    let mut lines = command.lines().map(str::trim).filter(|it| !it.is_empty());
    let line = lines.next().unwrap_or_default();
    let end = line.floor_char_boundary(LONGEST_COMMAND);
    let is_all = end == line.len() && lines.next().is_none();
    format!("{}{}", &line[..end], if is_all { "" } else { " …" })
}

/// `None` if somebody has stopped it. They know that.
fn how_it_ended(end: &agent::BackgroundEnd) -> Option<BackgroundEnd> {
    let details = &end.details;
    match end.why {
        Some(Stopped::Forgotten) => return Some(BackgroundEnd::Forgotten),
        Some(Stopped::HostEnds) => return Some(BackgroundEnd::WithHost),
        Some(Stopped::ByUser | Stopped::ByAgent | Stopped::Archived | Stopped::NoRight) => {
            return None;
        }
        None => {}
    }
    Some(match (end.how, details["ended"].as_str()) {
        (CallEnd::Finished, Some("timed_out")) => BackgroundEnd::TimedOut,
        (CallEnd::Finished, _) => BackgroundEnd::Exited {
            code: details["exit_code"].as_i64().map(|code| code as i32),
        },
        _ => BackgroundEnd::WithHost,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    #[test]
    fn only_what_does_nothing_for_a_day_is_forgotten() {
        let look = |silence, used| Look {
            command: String::new(),
            file: "".into(),
            output: String::new(),
            silence,
            used,
        };
        let long = 100 * HOUR;
        let after = |looks: &mut dyn FnMut(u32) -> (Look, bool)| {
            let mut quiet = Quiet::default();
            (1..1_000).find(|hour| {
                let (look, has_news) = looks(*hour);
                quiet.look(&look, HOUR, has_news)
            })
        };
        let idle = || look(long, Some(HOUR / 2));
        assert_eq!(after(&mut |_| (idle(), false)), Some(24));
        // It has started with something, and then nothing came any more.
        let begins = |hour| match hour {
            1..5 => look(Duration::ZERO, Some(HOUR * hour)),
            _ => look(HOUR * (hour - 4), Some(HOUR * 5)),
        };
        assert_eq!(after(&mut |hour| (begins(hour), false)), Some(29));
        // Somebody works with the agent now and then.
        assert_eq!(after(&mut |hour| (idle(), hour % 20 == 0)), None);
        // Something waits for work, and has to do a little of it all the time.
        let slow = |hour| look(long, Some(HOUR * hour / 30));
        assert_eq!(after(&mut |hour| (slow(hour), false)), Some(24));
        let busy = |hour| look(long, Some(HOUR * hour / 20));
        assert_eq!(after(&mut |hour| (busy(hour), false)), None);
        assert_eq!(after(&mut |_| (look(long, None), false)), None);
        let talks = |hour: u32| look(if hour % 20 == 0 { HOUR / 2 } else { long }, Some(HOUR / 2));
        assert_eq!(after(&mut |hour| (talks(hour), false)), None);
    }

    #[test]
    fn a_script_is_one_line_in_a_list() {
        assert_eq!(first_line("npm run dev"), "npm run dev");
        assert_eq!(first_line("\n  cd a\n\tmake\n"), "cd a …");
        assert_eq!(first_line(&"é".repeat(200)), "é".repeat(100) + " …");
        assert_eq!(first_line(""), "");
    }
}
