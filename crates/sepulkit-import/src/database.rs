//! What the desktop app knows about its sessions: titles, which ones are archived, and who has started them.
//!
//! That's in `data.db`, an SQLite database that the app uses all the time. SQLite would have to
//! write next to it even for reading, and could keep the app from cleaning up. So SQLite never gets
//! to see it. We read the files like any others, and let SQLite open a copy.

use std::{
    array,
    collections::{HashMap, HashSet},
    error::Error,
    fs::File,
    io::{self, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig, limits::Limit};
use sepulkit_core::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::{Project, copilot::plain, event::parse_time, files::read_at};

const NAME: &str = "data.db";
/// What isn't in the database itself yet, or shouldn't be there any more.
const LOGS: [&str; 2] = ["-wal", "-journal"];

/// Larger ones aren't worth the time.
const LARGEST: u64 = 1024 * 1024 * 1024;

/// How long all questions to it may take. For a real one, it's some milliseconds.
const PATIENCE: Duration = Duration::from_secs(30);

/// The longest text in bytes, and what all of them may take together.
const LONGEST: i32 = 10_000_000;
const MOST: usize = 200_000_000;
/// What a row takes, even if there's nothing in it.
const ROW: usize = 200;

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
    /// The session whose agent has started this one. That one may be gone.
    pub started_by: Option<String>,
}

/// Everything that the app knows. It's empty if this computer doesn't have the app.
#[derive(Debug, Default)]
pub(crate) struct App {
    /// By Copilot's IDs.
    pub sessions: HashMap<String, Details>,
    /// By the name of the repository on GitHub, in small letters, like `owner/name`.
    pub projects: HashMap<String, Project>,
    /// Whether it has a place for who has started a session. If not, that isn't there for any of them, and nobody
    /// can tell.
    pub says_who: bool,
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

/// It could be from anyone, for example in a folder that somebody has copied from another computer.
fn query(path: &Path) -> Result<App, Box<dyn Error + Send + Sync>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut db = Connection::open_with_flags(path, flags)?;
    let begun = Instant::now();
    db.progress_handler(10_000, Some(move || begun.elapsed() > PATIENCE))?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, LONGEST)?;
    // Nobody needs this copy any more in a moment, so SQLite doesn't have to tidy it up.
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    db.execute_batch(
        "PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;
         PRAGMA trusted_schema = OFF;",
    )?;
    let mut left = MOST;
    let mut app = App::default();
    let names = [
        "id",
        "title",
        "archived_at",
        "created_at",
        "updated_at",
        "forked_from_session_id",
    ];
    let has_sessions = read_table(&db, "sessions", names, &mut left, |row| {
        let [id, title, archived, created, changed, copy_of] = row;
        let Some(id) = id else { return };
        let time = |text: Option<String>| parse_time(&text?);
        let details = Details {
            title,
            is_archived: archived.is_some(),
            created: time(created),
            changed: time(changed),
            copy_of,
            project: None,
            started_by: None,
        };
        app.sessions.insert(id, details);
    })?;
    if !has_sessions {
        return Err("it has no sessions".into());
    }

    // Older versions of the app may not have the other tables.
    let mut projects = HashMap::new();
    let names = [
        "id",
        "name",
        "main_repo_path",
        "github_owner",
        "github_repo",
    ];
    read_table(&db, "projects", names, &mut left, |row| {
        let [id, name, folder, owner, repository] = row;
        let (Some(id), Some(name), Some(folder)) = (id, name, folder) else {
            return;
        };
        let folder = plain(&folder).into();
        let project = Project { folder, name };
        if let Some((owner, repository)) = owner.zip(repository) {
            let name = format!("{owner}/{repository}").to_lowercase();
            app.projects.insert(name, project.clone());
        }
        projects.insert(id, project);
    })?;

    // Most sessions belong to a workspace. Then the app shows its name instead of the title, and
    // it's the workspace that gets archived. If the user takes it out from under the session that has
    // started it, nobody has created it any more.
    let names = [
        "session_id",
        "name",
        "archived_at",
        "project_id",
        "creator_session_id",
    ];
    read_table(&db, "workspaces", names, &mut left, |row| {
        let [id, name, archived, project, started_by] = row;
        let Some(details) = id.and_then(|id| app.sessions.get_mut(&id)) else {
            return;
        };
        details.title = name.or(details.title.take());
        details.is_archived |= archived.is_some();
        details.project = project.and_then(|id| projects.get(&id).cloned());
        details.started_by = started_by;
    })?;

    // The others are chats.
    let names = ["session_id", "parent_session_id"];
    read_table(&db, "chat_parent_links", names, &mut left, |row| {
        let [id, started_by] = row;
        if let Some(details) = id.and_then(|id| app.sessions.get_mut(&id)) {
            details.started_by = details.started_by.take().or(started_by);
        }
    })?;
    app.says_who = columns_of(&db, "workspaces")?.contains("creator_session_id")
        && columns_of(&db, "chat_parent_links")?.contains("parent_session_id");
    Ok(app)
}

/// Empty if there's no such table. Only an ordinary one counts. Whatever a view or a computed column has in it
/// comes from a question to the database, and that could be about anything, without an end.
fn columns_of(
    db: &Connection,
    table: &str,
) -> Result<HashSet<String>, Box<dyn Error + Send + Sync>> {
    let kind = "SELECT type FROM pragma_table_list WHERE schema = 'main' AND name = ?1";
    let kind = db.query_row(kind, [table], |row| row.get::<_, String>(0));
    if kind.optional()?.as_deref() != Some("table") {
        return Ok(HashSet::new());
    }
    let mut columns = db.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let columns = columns.query_map([table], |row| row.get(0))?;
    Ok(columns.collect::<Result<_, _>>()?)
}

/// Passes on the texts in some columns of a table, row by row. Those that are empty are missing, and so
/// are the columns that this version of the app doesn't have. Returns whether there's such a table. `left` is
/// what may still be read.
fn read_table<const N: usize>(
    db: &Connection,
    table: &str,
    names: [&str; N],
    left: &mut usize,
    mut take: impl FnMut([Option<String>; N]),
) -> Result<bool, Box<dyn Error + Send + Sync>> {
    let columns = columns_of(db, table)?;
    if columns.is_empty() {
        return Ok(false);
    }
    let wanted = names.map(|name| if columns.contains(name) { name } else { "NULL" });
    let mut statement = db.prepare(&format!("SELECT {} FROM {table}", wanted.join(", ")))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let texts = array::from_fn(|column| {
            let text = row.get::<_, Option<String>>(column).ok()??;
            Some(text).filter(|text| !text.trim().is_empty())
        });
        let size: usize = texts.iter().flatten().map(String::len).sum();
        *left = left.checked_sub(ROW + size).ok_or("it's too large")?;
        take(texts);
    }
    Ok(true)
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
            project_id TEXT, creator_session_id TEXT);
        CREATE TABLE chat_parent_links (session_id TEXT, parent_session_id TEXT);
        CREATE TABLE projects (id TEXT, name TEXT, main_repo_path TEXT, github_owner TEXT,
            github_repo TEXT);
        INSERT INTO sessions VALUES
            ('a', 'Chat', 'user', NULL, '2026-01-01T00:00:00.007Z', NULL, NULL),
            ('b', 'Title', 'agent', NULL, NULL, NULL, 'a'),
            ('c', NULL, 'auto', '2026-01-01T00:00:00.000Z', NULL, NULL, NULL);
        INSERT INTO workspaces VALUES
            ('1', 'b', 'Name', '2026-01-01T00:00:00.000Z', 'p', 'a'),
            ('2', NULL, 'x', NULL, 'p', 'a'), ('3', 'c', 'C', NULL, 'gone', NULL),
            ('4', 'gone', 'x', NULL, NULL, NULL);
        INSERT INTO chat_parent_links VALUES ('a', 'gone'), ('b', 'c'), ('c', NULL), ('x', 'a');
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
        let started_by = ["a", "b", "c"].map(|id| details[id].started_by.as_deref());
        assert_eq!(started_by, [Some("gone"), Some("a"), None]);
        assert!(known.says_who);
        assert_eq!(
            known.projects,
            [("somebody/sepulkit".into(), project)].into()
        );
        assert_eq!(files(home.path()), before);
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);

        // Older versions, and something that isn't a database.
        app.execute_batch("DROP TABLE workspaces; ALTER TABLE sessions DROP COLUMN archived_at")
            .unwrap();
        let known = read(home.path(), scratch.path()).unwrap();
        let details = known.sessions;
        assert_eq!(titles(&details)[1], ("b", Some("Title"), false));
        assert_eq!(details["b"].started_by.as_deref(), Some("c"));
        assert!(!known.says_who);
        app.execute_batch("DROP TABLE chat_parent_links").unwrap();
        let details = read(home.path(), scratch.path()).unwrap().sessions;
        assert_eq!(details["b"].started_by, None);
        drop(app);
        fs::write(home.path().join(NAME), "nonsense").unwrap();
        assert!(read(home.path(), scratch.path()).is_err());
    }

    #[test]
    fn only_ordinary_tables_count() {
        let (home, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let app = Connection::open(home.path().join(NAME)).unwrap();
        app.execute_batch(SCHEMA).unwrap();
        // Without the limit, this one would never end.
        app.execute_batch(
            "DROP TABLE workspaces;
             CREATE VIEW workspaces AS
                 WITH RECURSIVE all_of_them(number) AS
                     (SELECT 1 UNION ALL SELECT number + 1 FROM all_of_them LIMIT 1000)
                 SELECT 'b' AS session_id, 'Name ' || number AS name FROM all_of_them;
             ALTER TABLE sessions ADD COLUMN computed TEXT AS (printf('%.*c', 1000, 'x'));",
        )
        .unwrap();
        let details = read(home.path(), scratch.path()).unwrap().sessions;
        assert_eq!(titles(&details)[1], ("b", Some("Title"), false));

        let read_some = |left: &mut usize| {
            let names = ["computed", "unknown", "title"];
            read_table(&app, "sessions", names, left, |[computed, unknown, _]| {
                assert_eq!((computed, unknown), (None, None));
            })
        };
        let problem = read_some(&mut (3 * ROW)).unwrap_err();
        assert_eq!(problem.to_string(), "it's too large");
        let mut left = 4 * ROW;
        assert!(read_some(&mut left).unwrap());
        assert_eq!(left, ROW - "ChatTitle".len());

        app.execute_batch(
            "ALTER TABLE sessions RENAME TO others;
             CREATE VIEW sessions AS SELECT * FROM others;",
        )
        .unwrap();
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
