//! Notices when somebody starts the Copilot CLI.
//!
//! As long as a program has a session open, there's a file next to its log that has the number of its process in
//! its name. Nothing else says which one that is, and the file goes with the program. So whoever wants to know
//! more about it has to look while it runs.

use std::{
    collections::HashSet,
    fs, io, mem,
    path::Path,
    time::{Duration, SystemTime},
};

use sepulkit_core::time::Timestamp;

use crate::{
    Client, Starter,
    copilot::{self, SESSIONS},
    event::parse_time,
    names::first_id,
};

/// The environment variable in which Copilot tells the commands of its agents whose they are.
pub const AGENT_SESSION: &str = "COPILOT_AGENT_SESSION_ID";

/// How often to look at a new session that isn't complete yet.
const LOOKS: u32 = 10;

/// Some systems don't note down at once that a folder has changed, or only a rough time.
const SETTLED: Duration = Duration::from_secs(2);

/// A session of the CLI that hasn't been there the last time.
#[derive(Clone, Debug, PartialEq)]
pub struct Begun {
    /// Its name in Copilot.
    pub name: String,
    created: Timestamp,
    /// The processes that have it open, and since when. Some have ended without tidying up, and then another one
    /// can have the same number by now.
    open_in: Vec<(u32, Timestamp)>,
}

impl Begun {
    /// Which processes may have created it.
    pub fn processes(&self) -> impl Iterator<Item = u32> {
        self.open_in.iter().map(|(process, _)| *process)
    }

    /// Whether the one that has this number now has done it. `begun` is when that was started. Otherwise, it has
    /// only got the number of another one, or it goes on with a session that was there before.
    pub fn is_by(&self, process: u32, begun: SystemTime) -> bool {
        let begun = Timestamp::from(begun);
        let has_it_open = |(id, since): &(u32, Timestamp)| *id == process && begun <= *since;
        begun <= self.created && self.open_in.iter().any(has_it_open)
    }
}

/// What somebody has seen of that so far.
#[derive(Default)]
pub struct Beginnings {
    has_looked: bool,
    /// The names of all sessions.
    known: HashSet<String>,
    /// When the folder with all of them has changed. `None` if something may have come since then.
    changed: Option<SystemTime>,
    /// These are new, but nobody has said yet who they belong to. With how often to look again.
    coming: Vec<(String, u32)>,
}

enum Found {
    NotYet,
    /// The desktop app says itself who has started those.
    OfOthers,
    Begun(Begun),
}

impl Beginnings {
    /// The first time, these are all sessions that somebody has open, or had open when they crashed. If nothing
    /// has changed since then, this hardly costs anything.
    pub(crate) fn look(&mut self, home: &Path) -> io::Result<Vec<Begun>> {
        let all = home.join(SESSIONS);
        let changed = fs::metadata(&all)?.modified()?;
        if self.changed != Some(changed) {
            let looks = match mem::replace(&mut self.has_looked, true) {
                true => LOOKS,
                false => 1,
            };
            for entry in fs::read_dir(&all)?.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !self.known.contains(&name) {
                    self.known.insert(name.clone());
                    self.coming.push((name, looks));
                }
            }
            let is_settled = changed.elapsed().is_ok_and(|it| it > SETTLED);
            self.changed = is_settled.then_some(changed);
        }
        let mut all = Vec::new();
        self.coming.retain_mut(|(name, looks)| {
            *looks -= 1;
            match find(home, name) {
                Found::NotYet => return *looks > 0,
                Found::OfOthers => {}
                Found::Begun(begun) => all.push(begun),
            }
            false
        });
        Ok(all)
    }

    /// Another session of Copilot, as the one that has started something. `None` if there's no such session.
    pub fn starter(&self, name: &str) -> Option<Starter> {
        self.known.contains(name).then(|| Starter {
            session: first_id(name),
            name: None,
            // The next look finds it, if it gets one.
            title: String::new(),
        })
    }
}

fn find(home: &Path, name: &str) -> Found {
    let place = copilot::place(home, name);
    let files = fs::read_dir(&place).into_iter().flatten().flatten();
    let open_in = files.filter_map(|file| {
        let process = process_in(file.file_name().to_str()?)?;
        // What the folder itself says about a file that's open can be old.
        let since = fs::metadata(file.path()).ok()?.modified().ok()?;
        Some((process, since.into()))
    });
    let open_in: Vec<_> = open_in.collect();
    if open_in.is_empty() {
        return Found::NotYet;
    }
    let about = copilot::about(&place).unwrap_or_default();
    let created = about.get("created_at").and_then(|time| parse_time(time));
    match about.get("client_name").map(|name| Client::of(name)) {
        Some(Client::Cli) => {}
        Some(_) => return Found::OfOthers,
        None => return Found::NotYet,
    }
    match created {
        Some(created) => Found::Begun(Begun {
            name: name.to_owned(),
            created,
            open_in,
        }),
        None => Found::NotYet,
    }
}

fn process_in(file: &str) -> Option<u32> {
    file.strip_prefix("inuse.")?
        .strip_suffix(".lock")?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Copilot(tempfile::TempDir);

    impl Copilot {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            fs::create_dir(home.path().join(SESSIONS)).unwrap();
            Self(home)
        }

        fn session(&self, name: &str) {
            fs::create_dir(copilot::place(self.0.path(), name)).unwrap();
        }

        fn write(&self, name: &str, file: &str, content: &str) {
            let place = copilot::place(self.0.path(), name);
            fs::write(place.join(file), content).unwrap();
        }

        fn begins(&self, name: &str, client: &str, process: u32) {
            self.session(name);
            self.write(name, &format!("inuse.{process}.lock"), "");
            let about = format!("client_name: {client}\ncreated_at: 2027-01-02T00:00:10.500Z\n");
            self.write(name, "workspace.yaml", &about);
        }

        fn look(&self, last: &mut Beginnings) -> Vec<String> {
            let begun = last.look(self.0.path()).unwrap().into_iter();
            let mut names: Vec<_> = begun.map(|begun| begun.name).collect();
            names.sort();
            names
        }
    }

    #[test]
    fn each_session_of_the_cli_is_seen_once() {
        let copilot = Copilot::new();
        copilot.begins("old", "github/cli", 1);
        copilot.session("without a program");
        let mut last = Beginnings::default();
        assert_eq!(copilot.look(&mut last), ["old"]);
        assert_eq!(copilot.look(&mut last), [""; 0]);

        copilot.begins("new", "github/cli", 1);
        copilot.begins("app", "github/autopilot", 1);
        copilot.session("coming");
        assert_eq!(copilot.look(&mut last), ["new"]);
        copilot.write("coming", "inuse.1.lock", "");
        copilot.write("coming", "workspace.yaml", "client_name: github/cli\n");
        assert_eq!(copilot.look(&mut last), [""; 0]);
        let about = "client_name: github/cli\ncreated_at: 2027-01-02T00:00:00Z\n";
        copilot.write("coming", "workspace.yaml", about);
        copilot.write("without a program", "workspace.yaml", about);
        copilot.write("without a program", "inuse.1.lock", "");
        assert_eq!(copilot.look(&mut last), ["coming"]);
        assert_eq!(copilot.look(&mut last), [""; 0]);

        // That doesn't go on forever.
        copilot.session("empty");
        for _ in 0..LOOKS {
            assert_eq!(copilot.look(&mut last), [""; 0]);
        }
        assert!(last.coming.is_empty());
        assert_eq!(last.starter("new").unwrap().session, first_id("new"));
        assert!(last.starter("../new").is_none());
    }

    #[test]
    fn only_the_process_that_has_created_it_counts() {
        let at = |millis: u64| Timestamp(1_800_000_000_000 + millis);
        let time = |millis: u64| {
            SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_000 + millis)
        };
        let begun = Begun {
            name: "a".into(),
            created: at(1000),
            open_in: vec![(1, at(1001)), (2, at(500))],
        };
        assert!(begun.is_by(1, time(900)));
        assert!(begun.is_by(1, time(1000)));
        assert!(!begun.is_by(3, time(900)), "it's another one");
        assert!(!begun.is_by(2, time(900)), "it has got the number later");
        assert!(!begun.is_by(1, time(1001)), "the session was there before");
        assert_eq!(process_in("inuse.12.lock"), Some(12));
        for file in ["inuse.12.hold", "inuse..lock", "inuse.-1.lock", "12"] {
            assert_eq!(process_in(file), None, "{file}");
        }
    }
}
