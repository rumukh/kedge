//! `sepulkit saved`: what agents have thrown away, for whoever wants it back.
//!
//! Nobody needs a host for this. It can be the host that's gone.

use std::{env, path::Path};

use sepulkit_link::place::Place;
use sepulkit_saved::{About, Back, Entry, Kept, Store};
use sepulkit_text::size;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    link::{Result, program},
    once::{line, print_json},
    screen::note,
    work::{SHORTEST_PART, ago_since, only_for_users, own_session},
};

/// Stands for everything.
const ALL: &str = "all";

/// With more files than this, a number says more than all their names.
const MOST_NAMES: usize = 20;

const NOTHING: &str = "Nothing is saved.";

pub fn run(what: &[String], restore: Option<&str>, delete: Option<&str>, json: bool) -> Result<()> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let store = Store::new(place.saved());
    let all = store.list();
    let show = |value: Value, lines: Vec<String>| match json {
        true => print_json(&value),
        false => lines.iter().for_each(|it| line(it)),
    };
    if let Some(id) = restore {
        return bring_back(&store, find(&store, all, id)?, what, show);
    }
    if let Some(id) = delete {
        only_for_users()?;
        let wanted = match id {
            ALL => all,
            id => vec![find(&store, all, id)?],
        };
        wanted.iter().for_each(|entry| store.delete(entry));
        note(&match wanted.iter().map(|it| it.files().count()).sum() {
            0 => NOTHING.into(),
            1 => "Deleted 1 file for good.".into(),
            files => format!("Deleted {files} files for good."),
        });
        return Ok(());
    }
    match what {
        [] if all.is_empty() && !json => note(NOTHING),
        [] => {
            let values = all.iter().map(|it| as_json(&store, it)).collect();
            show(values, describe_all(&store, &all));
        }
        [id] => {
            let entry = find(&store, all, id)?;
            show(with_files(&store, &entry), describe(&entry));
        }
        _ => {
            let program = program();
            return Err(format!(
                "Which one? To get files back: {program} saved --restore ID FILE..."
            ));
        }
    }
    Ok(())
}

/// The one with this ID, or whose ID ends like this.
fn find(store: &Store, all: Vec<Entry>, id: &str) -> Result<Entry> {
    let end = id.to_ascii_lowercase();
    let is_it = |it: &Entry| end.len() >= SHORTEST_PART && it.about.id.ends_with(&end);
    let mut found: Vec<Entry> = all.into_iter().filter(is_it).collect();
    match found.len() {
        0 => Err(format!(
            "Nothing with the ID \"{id}\" is saved. Maybe it was more than 14 days ago. `{} saved` \
             lists everything.",
            program()
        )),
        1 => Ok(found.remove(0)),
        _ => {
            let lines = describe_all(store, &found).join("\n");
            Err(format!("\"{id}\" fits several of them:\n{lines}"))
        }
    }
}

/// How many files something has thrown away, and how large they are together.
fn amount(entry: &Entry) -> String {
    let count = match entry.files().count() {
        1 => "1 file".into(),
        files => format!("{files} files"),
    };
    format!("{count}, {}", size(entry.files().map(|it| it.size).sum()))
}

/// A line for each.
fn describe_all(store: &Store, all: &[Entry]) -> Vec<String> {
    let rows = all.iter().map(|entry| {
        let about = &entry.about;
        let lines = about.command.lines().map(str::trim);
        let mut lines = lines.filter(|it| !it.is_empty());
        let first = lines.next().unwrap_or_default();
        let more = if lines.next().is_some() { " …" } else { "" };
        [
            store.short(&about.id).to_owned(),
            ago_since(about.at),
            amount(entry),
            format!("{first}{more}"),
        ]
    });
    let rows: Vec<[String; 4]> = rows.collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max();
    let [a, b, c] = [0, 1, 2].map(|column| width(column).unwrap_or_default());
    let lines = rows.iter().map(|[id, when, amount, command]| {
        format!("{id:<a$}  {when:<b$}  {amount:<c$}  {command}")
    });
    lines.collect()
}

fn describe(entry: &Entry) -> Vec<String> {
    let (about, when) = (&entry.about, ago_since(entry.about.at));
    let above = format!("{}, {when}, in {}", amount(entry), about.folder.display());
    let command = about.command.lines().map(|line| format!("  {line}"));
    let mut files: Vec<_> = entry.files().map(|it| it.path.display()).collect();
    files.sort_unstable_by_key(ToString::to_string);
    let files = files.iter().map(ToString::to_string);
    [above].into_iter().chain(command).chain(files).collect()
}

fn as_json(store: &Store, entry: &Entry) -> Value {
    let about = &entry.about;
    json!({
        "id": store.short(&about.id),
        "session": about.session,
        "command": about.command,
        "folder": about.folder,
        "at": about.at,
        "files": entry.files().count(),
        "bytes": entry.files().map(|it| it.size).sum::<u64>(),
    })
}

fn with_files(store: &Store, entry: &Entry) -> Value {
    let file =
        |kept: &Kept| json!({ "path": kept.path, "bytes": kept.size, "saved_as": kept.place });
    let mut all = as_json(store, entry);
    all["files"] = entry.files().map(file).collect();
    all
}

fn bring_back(
    store: &Store,
    mut entry: Entry,
    names: &[String],
    show: impl Fn(Value, Vec<String>),
) -> Result<()> {
    let from = &env::current_dir().map_err(|error| error.to_string())?;
    let id = store.short(&entry.about.id).to_owned();
    let mut wanted = Vec::new();
    for name in names {
        let found = entry.named(name, from);
        if found.is_empty() {
            return Err(format!(
                "\"{name}\" isn't among the files that this command has thrown away. `{} saved {id}` lists \
                 them.",
                program()
            ));
        }
        wanted.extend(found);
    }
    let new = Uuid::now_v7().to_string();
    let command = format!("sepulkit saved --restore {id} {}", names.join(" "));
    let session = own_session().unwrap_or_default();
    let about = About::new(new.clone(), session, command.trim_end().into(), from);
    let is_wanted = |kept: &Kept| names.is_empty() || wanted.contains(&kept.path);
    let files = store.restore(&mut entry, is_wanted, about);
    // The ID of what was in their place.
    let is_exchanged = files.iter().any(|(_, back)| *back == Back::Exchanged);
    let exchanged = is_exchanged.then(|| store.short(&new));
    show(
        results(&files, exchanged),
        describe_results(&files, exchanged),
    );
    let is_failed = |(_, back): &&(Kept, Back)| matches!(back, Back::Failed(_));
    match files.iter().filter(is_failed).count() {
        0 => Ok(()),
        1 => Err("1 file couldn't be put back.".into()),
        files => Err(format!("{files} files couldn't be put back.")),
    }
}

fn describe_results(files: &[(Kept, Back)], exchanged: Option<&str>) -> Vec<String> {
    let mut lines = Vec::new();
    for (states, does) in [
        (&[Back::Restored, Back::Exchanged][..], "Put back"),
        (&[Back::IsThere], "It was still there"),
    ] {
        let files = files.iter().filter(|(_, back)| states.contains(back));
        let paths: Vec<&Path> = files.map(|(kept, _)| &*kept.path).collect();
        match paths.len() {
            files if files > MOST_NAMES => lines.push(format!("{does}: {files} files")),
            _ => lines.extend(
                paths
                    .iter()
                    .map(|path| format!("{does}: {}", path.display())),
            ),
        }
    }
    lines.extend(files.iter().filter_map(|(kept, back)| match back {
        Back::Failed(why) => Some(format!("Not put back: {} ({why})", kept.path.display())),
        _ => None,
    }));
    lines.extend(exchanged.map(|id| {
        let program = program();
        format!(
            "What was there before is saved now. To get it back: {program} saved --restore {id}"
        )
    }));
    lines
}

fn results(files: &[(Kept, Back)], exchanged: Option<&str>) -> Value {
    let files = files.iter().map(|(kept, back)| {
        let (state, problem) = match back {
            Back::Restored => ("restored", None),
            Back::Exchanged => ("exchanged", None),
            Back::IsThere => ("was_there", None),
            Back::Failed(why) => ("failed", Some(why)),
        };
        json!({ "path": kept.path, "state": state, "problem": problem })
    });
    json!({ "files": files.collect::<Vec<_>>(), "exchanged": exchanged })
}
