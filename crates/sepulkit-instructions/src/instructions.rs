//! Finds the instructions of the user and of the project.

use std::path::{Path, PathBuf};

use crate::{
    LeftOut, Project, Reason, Situation, UserFolders,
    files::{self, CLAUDE, Files, Owner},
};

/// How many bytes all of them may have together. That's about 18,000 tokens, or 9% of the context.
/// The longest instructions of 40 well-known projects have half of it.
const ROOM: usize = 64_000;

/// In a folder of the project, the first of them counts more. The names on one line are for the same
/// thing, so the second one only counts if there's nothing with the first one. Many projects have
/// both, and then `CLAUDE.md` mostly just leads to the other one.
const NAMES: [&[&str]; 2] = [&["AGENTS.md", CLAUDE], &[".github/copilot-instructions.md"]];

pub struct Instructions {
    pub path: PathBuf,
    pub text: String,
}

struct Search<'a> {
    files: &'a Files<'a>,
    room: usize,
    found: Vec<Instructions>,
    left_out: &'a mut Vec<LeftOut>,
}

/// From general to specific.
pub fn find(
    user: &UserFolders,
    project: &Project,
    files: &Files,
    left_out: &mut Vec<LeftOut>,
) -> Vec<Instructions> {
    let mut search = Search {
        files,
        room: ROOM,
        found: Vec::new(),
        left_out,
    };
    // The most important ones come first, in case there isn't room for all of them.
    let of_user = user.instructions();
    for path in &of_user {
        search.look_at(path.clone(), Owner::User);
    }
    let count = search.found.len();
    for folder in &project.folders {
        for names in NAMES {
            for name in names {
                let path = files::inside(folder.path, name);
                if of_user.contains(&path) {
                    // The session is in Sepulkit's own folder.
                    break;
                }
                if folder.is_trusted {
                    if search.look_at(path, Owner::Project) {
                        break;
                    }
                } else if files::is_there(folder.path, name) {
                    search.leave_out(path, Reason::NotTrusted);
                    break;
                }
            }
        }
    }
    search.found[count..].reverse();
    search.found
}

/// See [`on_the_way_to`](crate::on_the_way_to).
pub fn on_the_way(user: &UserFolders, situation: &Situation, place: &Path) -> Vec<PathBuf> {
    let is_trusted = situation.is_trusted;
    // A very long one has a prefix, but the folders that it's compared with don't.
    let plain = place.to_str().and_then(|it| it.strip_prefix(r"\\?\"));
    let plain = plain.filter(|it| it.as_bytes().get(1) == Some(&b':'));
    let place = plain.map_or(place, Path::new);
    // The system prompt has looked everywhere from the session's folder upwards.
    let is_elsewhere = |folder: &&Path| !situation.folder.starts_with(folder) && is_trusted(folder);
    let has_some = |folder: &&Path| {
        let mut names = NAMES.iter().copied().flatten();
        names.any(|name| files::is_there(folder, name))
    };
    let folders = place.ancestors().take_while(is_elsewhere);
    // Nearly always, it ends here.
    let folders: Vec<_> = folders.filter(has_some).collect();
    if folders.is_empty() || !is_trusted(situation.folder) {
        return Vec::new();
    }

    let project = Project::new(situation);
    let files = Files::new(project.trusted(), is_trusted);
    let known = find(user, &project, &files, &mut Vec::new());
    let mut known: Vec<_> = known.into_iter().map(|it| it.text).collect();
    let mut found = Vec::new();
    for folder in folders {
        if sepulkit_paths::is_ignored(folder) {
            continue;
        }
        for names in NAMES {
            let look = |name| files.find(&files::inside(folder, name), ROOM + 1);
            let mut there = names.iter().filter_map(|name| look(name).transpose());
            // The system prompt goes without what's wrong with one, and so does this.
            let Some(Ok((file, content))) = there.next() else {
                continue;
            };
            let is_new = match text(content) {
                Ok(text) if text.is_empty() || known.contains(&text) => false,
                Ok(text) => {
                    known.push(text);
                    true
                }
                // It's too long for the system prompt or isn't UTF-8, but the agent can read it.
                Err(_) => true,
            };
            if is_new {
                found.push(file);
            }
        }
    }
    found.reverse();
    found
}

impl Search<'_> {
    /// Returns whether there's something at this place, also if nobody can use it.
    fn look_at(&mut self, path: PathBuf, owner: Owner) -> bool {
        let text = match self.files.read(&path, owner, self.room + 1) {
            Ok(None) => return false,
            Ok(Some(content)) if content.len() > self.room => Err(format!(
                "There's no room for it. All instructions together can have up to {} KB.",
                ROOM / 1_000
            )),
            Ok(Some(content)) => text(content),
            Err(problem) => Err(problem),
        };
        match text {
            Err(problem) => self.leave_out(path, Reason::Problem(problem)),
            Ok(text) if text.is_empty() => {}
            // Many projects have the same text twice, or a link, so that every agent finds it.
            Ok(text) => match self.found.iter().find(|other| other.text == text) {
                Some(same) => {
                    let same = same.path.clone();
                    self.leave_out(path, Reason::Replaced(same));
                }
                None => {
                    self.room -= text.len();
                    self.found.push(Instructions { path, text });
                }
            },
        }
        true
    }

    fn leave_out(&mut self, path: PathBuf, reason: Reason) {
        self.left_out.push(LeftOut { path, reason });
    }
}

/// The line ends are the same on every computer.
fn text(content: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(content).ok();
    let text = text.filter(|text| !text.contains('\0'));
    let text = text.ok_or("It isn't text in UTF-8.")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Ok(text.replace("\r\n", "\n").trim().to_owned())
}
