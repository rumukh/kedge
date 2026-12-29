//! What the desktop app knows about its sessions: titles, and which ones are archived.
//!
//! That's in `data.db`, an SQLite database that the app uses all the time. SQLite would have to
//! write next to it even for reading, and could keep the app from cleaning up. So SQLite never gets
//! to see it. We read the files like any others, and let SQLite open a copy.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write},
    path::Path,
    thread,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, Row, Statement, config::DbConfig};
use sepulkit_core::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::{Project, copilot::plain, event::parse_time, files::read_at};

const NAME: &str = "data.db";
/// What isn't in the database itself yet, or shouldn't be there any more.
const LOGS: [&str; 2] = ["-wal", "-journal"];

/// Larger ones aren't worth the time.
const LARGEST: u64 = 1024 * 1024 * 1024;

const ATTEMPTS: usize = 20;
const PAUSE: Duration = Duration::from_millis(50);

/// What the app knows about a session.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Details {
    pub title: Option<String>,
    pub is_archived: bool,
    pub created: Option<Timestamp>,
    pub changed: Option<Timestamp>,
    /// The session that this one started as a copy of.
    pub copy_of: Option<String>,
    pub project: Option<Project>,
}

/// Everything that the app knows. It's empty if this computer doesn't have the app.
#[derive(Debug, Default)]
pub(crate) struct App {
    /// By Copilot's IDs.
    pub sessions: HashMap<String, Details>,
    /// By the name of the repository on GitHub, in small letters, like `owner/name`.
    pub projects: HashMap<String, Project>,
}

pub(crate) fn read(home: &Path, scratch: &Path) -> io::Result<App> {
    if !home.join(NAME).exists() {
        return Ok(App::default());
    }
    let folder = tempfile::tempdir_in(scratch)?;
    copy(home, folder.path())?;
    query(&folder.path().join(NAME)).map_err(io::Error::other)
}

/// Copies the database together with its logs, as they were at one moment.
///
/// The database goes first. The app only changes it to move something there from the log. If it's
/// still the same after the log was copied, nothing was moved in between, so both fit together. And
/// if the start of the log is still the same, the app hasn't begun a new one.
fn copy(home: &Path, target: &Path) -> io::Result<()> {
    for _ in 0..ATTEMPTS {
        let mut copied = Vec::new();
        for (name, is_log) in names() {
            copied.push(copy_file(&home.join(&name), &target.join(&name), is_log)?);
        }
        let is_same = names().zip(&copied).all(|((name, _), copied)| {
            let path = home.join(name);
            match copied {
                Some((length, hash)) => hash_of(&path, *length, None).is_ok_and(|it| it == *hash),
                None => !path.exists(),
            }
        });
        if is_same {
            return Ok(());
        }
        thread::sleep(PAUSE);
    }
    Err(io::Error::other("Copilot changes it all the time"))
}

/// All files, and whether each is a log.
fn names() -> impl Iterator<Item = (String, bool)> {
    let logs = LOGS.iter().map(|end| (format!("{NAME}{end}"), true));
    [(NAME.to_owned(), false)].into_iter().chain(logs)
}

/// Returns the length and the hash. `None` if there's no such log.
fn copy_file(path: &Path, target: &Path, is_log: bool) -> io::Result<Option<(u64, [u8; 32])>> {
    let length = match path.metadata() {
        Ok(file) => file.len(),
        Err(error) if is_log && error.kind() == io::ErrorKind::NotFound => {
            // From the last attempt.
            let _ = std::fs::remove_file(target);
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if length > LARGEST {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "it's too large",
        ));
    }
    let hash = hash_of(path, length, Some(&mut File::create(target)?))?;
    Ok(Some((length, hash)))
}

fn hash_of(path: &Path, length: u64, mut copy: Option<&mut File>) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut offset = 0;
    while offset < length {
        let size = (length - offset).min(buffer.len() as u64) as usize;
        let (read, _) = read_at(path, offset, &mut buffer[..size])?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        if let Some(copy) = &mut copy {
            copy.write_all(&buffer[..read])?;
        }
        offset += read as u64;
    }
    Ok(hash.finalize().into())
}

fn query(path: &Path) -> rusqlite::Result<App> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)?;
    // Nobody needs this copy any more in a moment, so SQLite doesn't have to tidy it up.
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    db.execute_batch(
        "PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;
         PRAGMA trusted_schema = OFF;",
    )?;
    let mut sessions = HashMap::new();
    let mut statement = db.prepare("SELECT * FROM sessions")?;
    let columns = Columns::of(
        &statement,
        [
            "id",
            "title",
            "archived_at",
            "created_at",
            "updated_at",
            "forked_from_session_id",
        ],
    );
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let [id, title, archived, created, changed, copy_of] = columns.values(row);
        let Some(id) = id else { continue };
        let time = |text: Option<String>| parse_time(&text?);
        sessions.insert(
            id,
            Details {
                title,
                is_archived: archived.is_some(),
                created: time(created),
                changed: time(changed),
                copy_of,
                project: None,
            },
        );
    }
    drop(rows);

    // Older versions of the app may not have the other tables.
    let mut app = App {
        sessions,
        projects: HashMap::new(),
    };
    let mut projects = HashMap::new();
    if let Ok(mut statement) = db.prepare("SELECT * FROM projects") {
        let names = [
            "id",
            "name",
            "main_repo_path",
            "github_owner",
            "github_repo",
        ];
        let columns = Columns::of(&statement, names);
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let [id, name, folder, owner, repository] = columns.values(row);
            let (Some(id), Some(name), Some(folder)) = (id, name, folder) else {
                continue;
            };
            let folder = plain(&folder).into();
            let project = Project { folder, name };
            if let Some((owner, repository)) = owner.zip(repository) {
                let name = format!("{owner}/{repository}").to_lowercase();
                app.projects.insert(name, project.clone());
            }
            projects.insert(id, project);
        }
    }

    // Most sessions belong to a workspace. Then the app shows its name instead of the title, and
    // it's the workspace that gets archived.
    let Ok(mut statement) = db.prepare("SELECT * FROM workspaces") else {
        return Ok(app);
    };
    let names = ["session_id", "name", "archived_at", "project_id"];
    let columns = Columns::of(&statement, names);
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let [id, name, archived, project] = columns.values(row);
        let Some(details) = id.and_then(|id| app.sessions.get_mut(&id)) else {
            continue;
        };
        details.title = name.or(details.title.take());
        details.is_archived |= archived.is_some();
        details.project = project.and_then(|id| projects.get(&id).cloned());
    }
    Ok(app)
}

/// Where some columns are. Other versions of the app may not have all of them.
struct Columns<const N: usize>([Option<usize>; N]);

impl<const N: usize> Columns<N> {
    fn of(statement: &Statement<'_>, names: [&str; N]) -> Self {
        Self(names.map(|name| statement.column_index(name).ok()))
    }

    /// The texts that aren't empty.
    fn values(&self, row: &Row<'_>) -> [Option<String>; N] {
        self.0.map(|column| {
            let text = row.get::<_, Option<String>>(column?).ok()??;
            Some(text).filter(|text| !text.trim().is_empty())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const SCHEMA: &str = "
        PRAGMA journal_mode = WAL;
        CREATE TABLE sessions (id TEXT, title TEXT, title_source TEXT, archived_at TEXT,
            created_at TEXT, updated_at TEXT, forked_from_session_id TEXT);
        CREATE TABLE workspaces (id TEXT, session_id TEXT, name TEXT, archived_at TEXT,
            project_id TEXT);
        CREATE TABLE projects (id TEXT, name TEXT, main_repo_path TEXT, github_owner TEXT,
            github_repo TEXT);
        INSERT INTO sessions VALUES
            ('a', 'Chat', 'user', NULL, '2026-01-01T00:00:00.007Z', NULL, NULL),
            ('b', 'Title', 'agent', NULL, NULL, NULL, 'a'),
            ('c', NULL, 'auto', '2026-01-01T00:00:00.000Z', NULL, NULL, NULL);
        INSERT INTO workspaces VALUES
            ('1', 'b', 'Name', '2026-01-01T00:00:00.000Z', 'p'), ('2', NULL, 'x', NULL, 'p'),
            ('3', 'c', 'C', NULL, 'gone'), ('4', 'gone', 'x', NULL, NULL);
        INSERT INTO projects VALUES ('p', 'Sepulkit', '/work/sepulkit', 'Somebody', 'sepulkit'),
            ('q', 'Local', '/work/local', NULL, NULL);";

    fn titles(details: &HashMap<String, Details>) -> Vec<(&str, Option<&str>, bool)> {
        let mut titles: Vec<_> = details
            .iter()
            .map(|(id, it)| (id.as_str(), it.title.as_deref(), it.is_archived))
            .collect();
        titles.sort();
        titles
    }

    #[test]
    fn titles_come_from_a_copy() {
        let (home, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let nothing = read(home.path(), scratch.path()).unwrap();
        assert!(nothing.sessions.is_empty() && nothing.projects.is_empty());
        // The app has it open, and most of it is only in its log.
        let app = Connection::open(home.path().join(NAME)).unwrap();
        app.execute_batch(SCHEMA).unwrap();
        let before = files(home.path());
        let known = read(home.path(), scratch.path()).unwrap();
        let details = known.sessions;
        let expected = [
            ("a", Some("Chat"), false),
            ("b", Some("Name"), true),
            ("c", Some("C"), true),
        ];
        assert_eq!(titles(&details), expected);
        assert_eq!(details["a"].created, Some(Timestamp(1_767_225_600_007)));
        assert_eq!(details["b"].copy_of.as_deref(), Some("a"));
        let project = Project {
            folder: "/work/sepulkit".into(),
            name: "Sepulkit".into(),
        };
        assert_eq!(details["b"].project, Some(project.clone()));
        assert_eq!(details["c"].project, None);
        assert_eq!(
            known.projects,
            [("somebody/sepulkit".into(), project)].into()
        );
        assert_eq!(files(home.path()), before);
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);

        // An older version without workspaces, and something that isn't a database.
        app.execute_batch("DROP TABLE workspaces; ALTER TABLE sessions DROP COLUMN archived_at")
            .unwrap();
        let details = read(home.path(), scratch.path()).unwrap().sessions;
        assert_eq!(titles(&details)[1], ("b", Some("Title"), false));
        drop(app);
        fs::write(home.path().join(NAME), "nonsense").unwrap();
        assert!(read(home.path(), scratch.path()).is_err());
    }

    fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
        let files = fs::read_dir(folder).unwrap().map(|file| {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            // The app has locked the third one.
            let is_shared = name.ends_with("-shm");
            let content = if is_shared {
                Vec::new()
            } else {
                fs::read(file.path()).unwrap()
            };
            (name, content)
        });
        let mut files: Vec<_> = files.collect();
        files.sort();
        files
    }

    /// While someone writes all the time, the copies are still complete.
    #[test]
    fn a_copy_is_never_torn() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let (home, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let app = Connection::open(home.path().join(NAME)).unwrap();
        app.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = OFF;
             PRAGMA wal_autocheckpoint = 10;
             CREATE TABLE sessions (id TEXT PRIMARY KEY, title TEXT);",
        )
        .unwrap();
        for id in 0..40 {
            let title = "x".repeat(500);
            app.execute(
                "INSERT INTO sessions VALUES (?1, ?2)",
                (id.to_string(), title),
            )
            .unwrap();
        }
        let is_done = &AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut round = 0;
                while !is_done.load(Ordering::Relaxed) {
                    // All titles change together, so a mixture would be a torn copy.
                    round += 1;
                    let title = round.to_string().repeat(100);
                    app.execute("UPDATE sessions SET title = ?1", [title])
                        .unwrap();
                    thread::sleep(Duration::from_millis(100));
                }
            });
            let mut good = 0;
            for _ in 0..5 {
                let Ok(app) = read(home.path(), scratch.path()) else {
                    continue;
                };
                let details = app.sessions;
                good += 1;
                assert_eq!(details.len(), 40);
                let first = &details["0"].title;
                assert!(details.values().all(|details| details.title == *first));
            }
            is_done.store(true, Ordering::Relaxed);
            assert!(good > 0);
        });
    }
}
