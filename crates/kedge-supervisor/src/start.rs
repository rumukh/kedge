//! Starts the supervisor, for clients and hosts that find none.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use kedge_link::{client::IN_USE, place::Place};
use tokio::process::Child;

use crate::{
    state::{self, Version},
    version::{Versions, program},
};

/// A supervisor that holds the lock but doesn't open its pipe for this long is stuck. The next one
/// ends it.
const LONGEST_START: Duration = Duration::from_secs(20);

const LONGEST_PAUSE: Duration = Duration::from_secs(10);

/// The supervisor to start now. `own` is the folder of the program that asks, for when no version
/// is installed. If the first one didn't work, `failures` leads to the next best one. So a broken
/// supervisor never keeps the user from Kedge.
pub fn supervisor(place: &Place, own: &Path, failures: usize) -> PathBuf {
    let versions = Versions::of(&place.folder);
    let state = state::read(&versions.state()).ok().flatten();
    let state = state.unwrap_or_default();
    let last = state.supervisor.into_iter().chain(state.current);
    let known = last.chain(state.before);
    let mut folders: Vec<PathBuf> = known.map(|version| versions.folder(&version)).collect();
    // Without a state, the version that somebody has just started is the best guess.
    folders.push(own.to_owned());
    let others = versions.all().into_iter();
    let others = others.map(|other| versions.folder(&Version::named(other.name)));
    folders.extend(others);

    let mut programs = Vec::new();
    for folder in folders {
        let program = program::path(&folder, program::SUPERVISOR);
        if program.is_file() && !programs.contains(&program) {
            programs.push(program);
        }
    }
    match programs.len() {
        0 => program::path(own, program::SUPERVISOR),
        count => programs.swap_remove(failures % count),
    }
}

/// Starts a supervisor that outlives this program. It opens no window, and it keeps nothing of this
/// program open: a script that reads our output would otherwise wait until it ends.
///
/// Whoever calls this should keep the result. On Unix, a program that nobody waits for stays in the
/// list of processes when it has ended.
pub fn start(place: &Place, program: &Path) -> io::Result<Child> {
    let command = || {
        let mut command = Command::new(program);
        command
            .env("KEDGE_FOLDER", &place.folder)
            .env("KEDGE_PIPE", &place.pipe)
            .current_dir(&place.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let start = |flags| {
            let mut command = command();
            command.creation_flags(flags).inherit_handles(false);
            tokio::process::Command::from(command).spawn()
        };
        // Some terminals end everything in their job when they close. Not all of them let go.
        start(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| start(CREATE_NO_WINDOW))
    }
    #[cfg(not(windows))]
    tokio::process::Command::from(command()).spawn()
}

/// Starts the next supervisor whenever there's none.
pub struct Caretaker {
    place: Place,
    own: PathBuf,
    /// And since when nobody has heard from it.
    started: Option<(Child, Option<Instant>)>,
    /// In a row.
    failures: usize,
    not_before: Instant,
}

impl Caretaker {
    /// `own` is the folder of this program.
    pub fn new(place: Place, own: PathBuf) -> Self {
        Self {
            place,
            own,
            started: None,
            failures: 0,
            not_before: Instant::now(),
        }
    }

    /// Call this over and over while there's no supervisor, on a runtime of Tokio.
    pub fn look(&mut self) {
        if let Some((child, since)) = &mut self.started {
            let is_late = since.is_some_and(|since| since.elapsed() > LONGEST_START);
            match child.try_wait() {
                // It's coming, or it's about to take over again from one that has died.
                Ok(None) if !is_late => {
                    since.get_or_insert_with(Instant::now);
                    return;
                }
                // Somebody else was faster, or has a supervisor that's stuck.
                Ok(Some(status)) if status.code() == Some(IN_USE) => {}
                result => {
                    tracing::warn!(?result, "the supervisor doesn't work");
                    let _ = child.start_kill();
                    self.failures += 1;
                }
            }
            self.started = None;
            let pause = Duration::from_millis(100) * 2_u32.pow(self.failures.min(10) as u32);
            self.not_before = Instant::now() + pause.min(LONGEST_PAUSE);
        }
        if Instant::now() < self.not_before {
            return;
        }
        let program = supervisor(&self.place, &self.own, self.failures);
        tracing::info!(program = %program.display(), "starting the next supervisor");
        match start(&self.place, &program) {
            Ok(child) => self.started = Some((child, Some(Instant::now()))),
            Err(error) => {
                tracing::error!(%error, "can't start the supervisor");
                self.failures += 1;
                self.not_before = Instant::now() + LONGEST_PAUSE;
            }
        }
    }

    /// There's one again.
    pub fn rest(&mut self) {
        self.failures = 0;
        if let Some((_, since)) = &mut self.started {
            *since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::state::{State, StateFile};

    #[test]
    fn if_one_supervisor_doesnt_work_another_one_gets_its_turn() {
        let base = tempfile::tempdir().unwrap();
        let place = Place::new(&base.path().join("kedge")).unwrap();
        let versions = Versions::of(&place.folder);
        let create = |folder: &Path| {
            fs::create_dir_all(folder).unwrap();
            fs::write(program::path(folder, program::SUPERVISOR), "").unwrap();
        };
        let own = base.path().join("build");
        let program = |failures| {
            let program = supervisor(&place, &own, failures);
            program.parent().unwrap().to_owned()
        };
        // Nothing is there at all, so the error should say so.
        assert_eq!(program(0), own);

        create(&own);
        let [first, second] = ["1", "2"].map(Version::named);
        create(&versions.folder(&first));
        create(&versions.folder(&second));
        assert_eq!(program(0), own, "nobody knows better yet");

        let (mut file, _) = StateFile::open(&versions.state()).unwrap();
        let state = State {
            supervisor: Some(second.clone()),
            current: Some(second.clone()),
            before: vec![Version::named("gone"), first.clone()],
            ..State::default()
        };
        file.save(&state).unwrap();
        let expected = [
            versions.folder(&second),
            versions.folder(&first),
            own.clone(),
        ];
        for (failures, expected) in expected.iter().cycle().take(7).enumerate() {
            assert_eq!(program(failures), *expected);
        }
    }
}
