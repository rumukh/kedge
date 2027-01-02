//! What goes on in the background of a session: commands whose calls have returned before their end.
//!
//! The agent knows what goes on there and what follows from each end, and the shell tool looks after
//! the commands. This brings the two together, and shows clients what's there. It also stops what
//! nobody wants any more: whatever is left in an archived session, and what everybody has forgotten.
//! And if the agent waits for something that does nothing, or that goes on long after its limit, it has to look.
//!
//! Extensions can keep programs running, too. The user sees and stops them in the same way, but their
//! extension looks after them, and the agent doesn't know them.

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
use sepulkit_extensions::Running;
use sepulkit_link::{
    extension::{BackgroundEnd, BackgroundKind, BackgroundOutput, InBackground},
    files,
};
use sepulkit_tools::{Look, Ongoing};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{carry_out::Accepted, open::Open, work};
use crate::{names, rpc::Fault, show::texts};

/// So many looks in a row have to find nothing until a command counts as one that does nothing.
const LOOKS: u32 = 24;

/// In bytes. A command can be a whole script.
const LONGEST_COMMAND: usize = 200;

/// Finds out which of them do nothing any more.
#[derive(Default)]
pub struct Watch {
    /// When something has happened in the conversation.
    news: Option<Instant>,
    /// For what everybody has forgotten.
    forgotten: Round,
    /// For what the agent waits for in vain.
    silent: Round,
    /// For what it waits for although it should have ended long ago.
    late: Round,
}

/// How far the looks at one command have come, for the next host.
#[derive(Default, Serialize, Deserialize)]
struct Looks {
    #[serde(default)]
    forgotten: Quiet,
    #[serde(default)]
    silent: Quiet,
    #[serde(default)]
    late: Quiet,
}

impl Watch {
    fn looks_at(&self, call: ExecutionId) -> Looks {
        let quiet = |round: &Round| round.quiet.get(&call).copied().unwrap_or_default();
        Looks {
            forgotten: quiet(&self.forgotten),
            silent: quiet(&self.silent),
            late: quiet(&self.late),
        }
    }

    /// Goes on where the last host has stopped looking.
    fn goes_on(&mut self, call: ExecutionId, looks: Looks) {
        self.forgotten.quiet.insert(call, looks.forgotten);
        self.silent.quiet.insert(call, looks.silent);
        self.late.quiet.insert(call, looks.late);
    }

    pub fn next_look(&self) -> Option<Instant> {
        let all = [&self.forgotten, &self.silent, &self.late];
        all.iter().filter_map(|round| round.next).min()
    }

    pub fn has_news(&mut self) {
        self.news = Some(Instant::now());
    }
}

/// Looks at some of them every now and then.
#[derive(Default)]
struct Round {
    next: Option<Instant>,
    quiet: HashMap<ExecutionId, Quiet>,
}

impl Round {
    /// Those for which each look in all this time has found the same. `has_enough` counts that, and it gets
    /// the time since the last look.
    fn find(
        &mut self,
        ongoing: &Ongoing,
        calls: &[ExecutionId],
        time: Duration,
        has_enough: impl Fn(&mut Quiet, &Look, Duration) -> bool,
    ) -> Vec<ExecutionId> {
        self.quiet.retain(|call, _| calls.contains(call));
        let (now, pause) = (Instant::now(), time / LOOKS);
        if calls.is_empty() {
            self.next = None;
        }
        if calls.is_empty() || *self.next.get_or_insert(now + pause) > now {
            return Vec::new();
        }
        self.next = Some(now + pause);
        let found = calls.iter().filter(|call| {
            let quiet = self.quiet.entry(**call).or_default();
            let look = ongoing.look(**call);
            look.is_some_and(|look| has_enough(quiet, &look, pause))
        });
        found.copied().collect()
    }
}

/// For how long a command has done hardly anything.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
struct Quiet {
    looks: u32,
    /// How much processor time it had used before that. `None` as long as nobody has measured it.
    #[serde(skip_serializing_if = "Option::is_none")]
    used: Option<Duration>,
    /// The same for the bytes that it had read and written.
    #[serde(skip_serializing_if = "Option::is_none")]
    moved: Option<u64>,
}

impl Quiet {
    /// Counts looks and not hours, because a computer that sleeps leaves nobody the time to do
    /// anything. Returns whether that was long enough. `is_needed` says that it counts as busy in any case.
    fn look(&mut self, look: &Look, pause: Duration, is_needed: bool) -> bool {
        // The first measurement only comes after a while. What it has done until then was for its start. Later ones
        // can be less than that, see `Look::used`.
        fn least<T: Ord>(before: Option<T>, now: Option<T>) -> Option<T> {
            match (before, now) {
                (Some(before), Some(now)) => Some(before.min(now)),
                (before, now) => before.or(now),
            }
        }
        self.used = least(self.used, look.used);
        self.moved = least(self.moved, look.moved);
        let used = look.used.zip(self.used);
        let computes = used.is_some_and(|(now, before)| now.saturating_sub(before) >= pause);
        let moved = look.moved.zip(self.moved);
        let moves = |(now, before): (u64, u64)| Look::moves(now - before, pause * LOOKS);
        if is_needed || look.silence < pause || computes || moved.is_some_and(moves) {
            *self = Self {
                looks: 0,
                used: look.used,
                moved: look.moved,
            };
            return false;
        }
        self.looks += 1;
        self.looks >= LOOKS
    }

    /// The same for how long it has been going on after its limit, whatever it does.
    fn is_late(&mut self, look: &Look) -> bool {
        self.looks += u32::from(look.is_over_time);
        self.looks > LOOKS
    }
}

impl Open {
    /// Waits for the ends of what this host still runs, although the session was just opened. That's so
    /// if the last host has handed it over, or if the session has crashed.
    pub fn follow(&mut self, alive: &[ExecutionId]) {
        for call in alive {
            let mut known = self.agent.agent().background().iter();
            if !known.any(|it| it.call == *call) {
                // That it goes on wasn't saved any more, so the agent doesn't know it.
                self.host.ongoing.stop(*call);
            }
            let looks = self.host.ongoing.remembered(*call);
            let looks = looks.and_then(|looks| serde_json::from_value(looks).ok());
            self.watch.goes_on(*call, looks.unwrap_or_default());
            let watcher = self.changes.watcher.clone();
            work::follow(&self.host, *call, self.reports.clone(), watcher);
        }
    }

    /// The next host goes on with looking at what they do.
    fn remember_looks(&self) {
        for it in self.agent.agent().background() {
            let looks = json!(self.watch.looks_at(it.call));
            self.host.ongoing.remember(it.call, looks);
        }
    }

    /// Ends one, or all. That takes a moment. Fails if another host has one of them by now.
    pub fn stop_background(
        &mut self,
        only: Option<ExecutionId>,
        why: Stopped,
    ) -> Result<Accepted, Fault> {
        let all = self.agent.agent().background().iter().map(|it| it.call);
        let calls: Vec<ExecutionId> = all
            .filter(|call| only.is_none_or(|only| only == *call))
            .collect();
        let mut running = self.host.extensions.all.running(self.id);
        running.retain(|it| only.is_none_or(|only| only == it.id));
        running.iter().for_each(Running::stop);
        let mut done = match calls.is_empty() && running.is_empty() {
            true => Ok(Accepted::Already),
            false => Ok(Accepted::Done),
        };
        for call in calls {
            // The agent only says so when it has saved everything, and that can take as long as it
            // takes.
            match self.host.ongoing.stop(call) {
                true => self.report(Input::StopBackground { call, why }),
                false => {
                    done = Err(Fault::invalid(
                        "Sepulkit is just changing to another version. Try again in a moment.",
                    ));
                }
            }
        }
        done
    }

    /// What one of them has printed lately. It may have ended, and its agent doesn't know that yet.
    pub fn read_background(&self, call: ExecutionId) -> Result<BackgroundOutput, Fault> {
        // The user may have entered a key after it was printed, or it's from an earlier version, which didn't look.
        let hide = |text: String| self.host.hidden.hide(&text).into_owned();
        let running = self.host.extensions.all.running(self.id);
        if let Some(it) = running.iter().find(|it| it.id == call) {
            return Ok(BackgroundOutput {
                text: hide(it.recent()),
                note: None,
            });
        }
        let agent = self.agent.agent();
        let is_running = agent.background().iter().any(|it| it.call == call);
        let look = self.host.ongoing.look(call).filter(|_| is_running);
        let mut notes = agent.waiting().iter();
        // If there are two about it, its end is the latest.
        let note = notes.rfind(|note| {
            let ended = note.ended.as_ref().map(|end| end.what.call);
            ended.or(note.silent) == Some(call)
        });
        let words = note.map(|note| texts(&note.message.parts));
        let ended = note.filter(|note| note.ended.is_some()).and(words.as_ref());
        // The first line only says what it was.
        let output = ended.map(|text| text.split_once('\n').map_or("", |(_, output)| output));
        match look.map(|look| look.output).or(output.map(Into::into)) {
            Some(text) => Ok(BackgroundOutput {
                text: hide(text),
                note: words.map(hide),
            }),
            None => Err(Fault::invalid("This isn't running any more.")),
        }
    }

    pub fn look_at_background(&mut self) {
        let next_look = self.watch.next_look();
        let agent = self.agent.agent();
        let is_working = agent.turn().is_some();
        let all: Vec<ExecutionId> = agent.background().iter().map(|it| it.call).collect();
        let awaited = agent.waits_for().filter(|it| !it.is_silent);
        let awaited: Vec<ExecutionId> = awaited.map(|it| it.call).collect();
        let is_archived = SessionStatus(self.state.status).contains(SessionStatus::IsArchived);
        if is_archived && !is_working {
            if !all.is_empty() || self.has_running() {
                let _ = self.stop_background(None, Stopped::Archived);
            }
            self.host.ongoing.release_build_servers(self.id);
        }

        let (host, news) = (self.host.clone(), self.watch.news);
        let is_forgotten = |quiet: &mut Quiet, look: &Look, pause: Duration| {
            // Some jobs compute for days without a word. If nobody knows, it may be one of them.
            let may_compute = look.used.is_none();
            let has_news = news.is_some_and(|at| at.elapsed() < pause);
            quiet.look(look, pause, is_working || may_compute || has_news)
        };
        let forgotten = &mut self.watch.forgotten;
        for call in forgotten.find(&host.ongoing, &all, host.forget, is_forgotten) {
            let _ = self.stop_background(Some(call), Stopped::Forgotten);
        }
        let is_silent = |quiet: &mut Quiet, look: &Look, pause| quiet.look(look, pause, false);
        let silent = &mut self.watch.silent;
        for call in silent.find(&host.ongoing, &awaited, host.silence, is_silent) {
            if let Some(mut parts) = host.ongoing.silence_of(call) {
                host.hidden.hide_in_parts(&mut parts);
                self.report(Input::BackgroundSilent { call, parts });
            }
        }
        let is_late = |quiet: &mut Quiet, look: &Look, _| quiet.is_late(look);
        let late = &mut self.watch.late;
        for call in late.find(&host.ongoing, &awaited, host.overtime, is_late) {
            if let Some(mut parts) = host.ongoing.overtime_of(call) {
                host.hidden.hide_in_parts(&mut parts);
                self.report(Input::BackgroundSilent { call, parts });
            }
        }
        if self.watch.next_look() != next_look {
            self.remember_looks();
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
            awaited: waits_for.contains(&it.call),
            silent: it.is_silent,
            ended,
            extension: None,
        };
        let ended = agent.waiting().iter().filter_map(|note| {
            let end = note.ended.as_ref()?;
            Some(show(&end.what, Some(how_it_ended(end)?)))
        });
        let running = agent.background().iter().map(|it| show(it, None));
        let of_extensions = self.host.extensions.all.running(self.id).into_iter();
        let of_extensions = of_extensions.map(|it| InBackground {
            id: it.id.to_string(),
            kind: BackgroundKind::Server,
            command: first_line(&it.line()),
            started_at: names::time(it.since),
            turn: None,
            file: None,
            awaited: false,
            silent: false,
            ended: None,
            extension: Some(it.extension.to_string()),
        });
        let mut all: Vec<InBackground> = ended.chain(running).chain(of_extensions).collect();
        // They keep their places when they end. The IDs say in which order they were started.
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all
    }

    /// The same for everyone else.
    pub fn sync_background(&mut self) {
        let old = self.chat.background_work.iter().flatten();
        let old: Vec<String> = old.filter_map(id_of).map(str::to_owned).collect();
        let running = self.host.extensions.all.running(self.id);
        let new = in_ahp(self.agent.agent(), &running);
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

/// What goes on, as AHP has it in the state of a chat. The second ones are those of extensions.
pub fn in_ahp(agent: &Agent, running: &[Running]) -> Vec<BackgroundWork> {
    let show = |id: ExecutionId, label: String, since, command: &str| {
        BackgroundWork::Shell(BackgroundShellWork {
            id: id.to_string(),
            label,
            started_at: names::time(since),
            meta: None,
            command: command.to_owned(),
            terminal: None,
        })
    };
    let all = agent.background().iter();
    let all = all.map(|it| show(it.call, it.title.clone(), it.since, command(it)));
    let running = running.iter().map(|it| {
        let label = format!("{} (extension {})", it.line(), it.extension);
        show(it.id, label, it.since, &it.line())
    });
    all.chain(running).collect()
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
            moved: None,
            is_over_time: false,
        };
        let long = 100 * HOUR;
        let after = |looks: &mut dyn FnMut(u32) -> (Look, bool)| {
            let mut quiet = Quiet::default();
            (1..1_000).find(|hour| {
                let (look, is_needed) = looks(*hour);
                quiet.look(&look, HOUR, is_needed)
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
        // It has needed nearly an hour to start, but nobody knew that at first, so it counted as busy.
        let starts = |hour| match hour {
            1..4 => (look(long, None), true),
            4..14 => (look(long, Some(HOUR * 9 / 10)), false),
            _ => (look(long, Some(HOUR * 11 / 10)), false),
        };
        assert_eq!(after(&mut |hour| starts(hour)), Some(27));
        // The next host begins to count again.
        let moves = |hour| look(long, Some(HOUR * (hour % 30)));
        assert_eq!(after(&mut |hour| (moves(hour), false)), None);
        // If nobody knows what it computes, only its silence counts.
        assert_eq!(after(&mut |_| (look(long, None), false)), Some(24));
        let talks = |hour: u32| look(if hour % 20 == 0 { HOUR / 2 } else { long }, Some(HOUR / 2));
        assert_eq!(after(&mut |hour| (talks(hour), false)), None);
        // A quiet download hardly computes. What a server reads and writes while it waits is much less.
        let moves = |hour: u32, bytes: u64| Look {
            moved: Some(9_000_000_000 + u64::from(hour) * bytes),
            ..idle()
        };
        assert_eq!(after(&mut |hour| (moves(hour, 3_600_000_000), false)), None);
        assert_eq!(after(&mut |hour| (moves(hour, 3_600_000), false)), Some(24));
    }

    #[test]
    fn time_after_the_limit_counts_whatever_happens() {
        let mut quiet = Quiet::default();
        let is_late = (1..1_000).find(|look: &u32| {
            quiet.is_late(&Look {
                command: String::new(),
                file: "".into(),
                output: String::new(),
                silence: Duration::ZERO,
                used: Some(HOUR * *look),
                moved: None,
                is_over_time: *look >= 10,
            })
        });
        assert_eq!(is_late, Some(34));
    }

    #[test]
    fn a_script_is_one_line_in_a_list() {
        assert_eq!(first_line("npm run dev"), "npm run dev");
        assert_eq!(first_line("\n  cd a\n\tmake\n"), "cd a …");
        assert_eq!(first_line(&"é".repeat(200)), "é".repeat(100) + " …");
        assert_eq!(first_line(""), "");
    }
}
